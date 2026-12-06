"""Structured parsers, renderers and live comparators for core system & Niri configs.

Every structured editor in Control Center renders new text through these helpers
and routes saves through ``DiffSheet`` -> ``config_files_backend.save_config()``
so validation, user-space backups, Polkit writes, and live reloads stay unified.
"""
from __future__ import annotations

import ast
import configparser
import math
from pathlib import Path
import re
import shlex
import shutil
import subprocess

import desktop_settings
import kdl_resolver

BASE = Path(__file__).resolve().parent.parent


# ---------------------------------------------------------------------------
# 1. ZRAM Generator (/etc/systemd/zram-generator.conf)
# ---------------------------------------------------------------------------
def zram_parse(text: str) -> dict:
    """Parse ``[zram0]`` fields from ``zram-generator.conf``."""
    parser = configparser.ConfigParser(interpolation=None, strict=False)
    parser.optionxform = str  # preserve exact key casing
    try:
        parser.read_string(text or "")
    except configparser.Error:
        pass
    sec = parser["zram0"] if parser.has_section("zram0") else {}
    raw_prio = sec.get("swap-priority", "100").strip()
    try:
        prio = int(raw_prio)
    except ValueError:
        prio = 100
    extra_keys = {
        k: v for k, v in sec.items()
        if k not in ("zram-size", "compression-algorithm", "swap-priority", "fs-type")
    }
    return {
        "zram_size": sec.get("zram-size", "ram / 2").strip(),
        "compression_algorithm": sec.get("compression-algorithm", "zstd").strip(),
        "swap_priority": prio,
        "fs_type": sec.get("fs-type", "swap").strip() or "swap",
        "extra": extra_keys,
    }


def zram_render(data: dict, orig_text: str = "") -> str:
    """Render ``/etc/systemd/zram-generator.conf`` cleanly preserving comments and extra sections."""
    size = str(data.get("zram_size", "16384")).strip() or "ram / 2"
    algo = str(data.get("compression_algorithm", "zstd")).strip() or "zstd"
    prio = int(data.get("swap_priority", 100))
    fs_type = str(data.get("fs_type", "swap")).strip() or "swap"
    extra = data.get("extra") or {}

    desired = {
        "zram-size": size,
        "compression-algorithm": algo,
        "swap-priority": str(prio),
        "fs-type": fs_type,
        **{str(k): str(v) for k, v in extra.items()},
    }

    if not orig_text.strip():
        lines = ["[zram0]"] + [f"{k} = {v}" for k, v in desired.items()]
        return "\n".join(lines) + "\n"

    out_lines: list[str] = []
    in_zram0 = False
    found_section = False
    written: set[str] = set()

    def _flush_missing():
        for k, v in desired.items():
            if k not in written:
                out_lines.append(f"{k} = {v}")
                written.add(k)

    for line in orig_text.splitlines():
        stripped = line.strip()
        if stripped.startswith("[") and stripped.endswith("]"):
            if in_zram0:
                _flush_missing()
            in_zram0 = stripped.lower() == "[zram0]"
            if in_zram0:
                found_section = True
            out_lines.append(line)
            continue
        if in_zram0 and stripped and not stripped.startswith(("#", ";")) and "=" in line:
            k = line.split("=", 1)[0].strip()
            if k in desired:
                out_lines.append(f"{k} = {desired[k]}")
                written.add(k)
                continue
        out_lines.append(line)

    if in_zram0:
        _flush_missing()
    if not found_section:
        if out_lines and out_lines[-1].strip():
            out_lines.append("")
        out_lines.append("[zram0]")
        _flush_missing()
    return "\n".join(out_lines).rstrip("\n") + "\n"


def _eval_zram_ast(node: ast.AST, ram: float, depth: int = 0) -> float:
    if depth > 16:
        raise ValueError("expression too deeply nested")
    if isinstance(node, ast.Expression):
        return _eval_zram_ast(node.body, ram, depth + 1)
    if isinstance(node, ast.Constant):
        if isinstance(node.value, bool) or not isinstance(node.value, (int, float)):
            raise ValueError("invalid constant")
        val = float(node.value)
        if not math.isfinite(val):
            raise ValueError("non-finite constant")
        return val
    if isinstance(node, ast.Name):
        if node.id == "ram":
            return ram
        raise ValueError("unknown identifier")
    if isinstance(node, ast.UnaryOp):
        operand = _eval_zram_ast(node.operand, ram, depth + 1)
        if isinstance(node.op, ast.UAdd):
            return +operand
        if isinstance(node.op, ast.USub):
            return -operand
        raise ValueError("unsupported unary operator")
    if isinstance(node, ast.BinOp):
        left = _eval_zram_ast(node.left, ram, depth + 1)
        right = _eval_zram_ast(node.right, ram, depth + 1)
        if isinstance(node.op, ast.Add):
            res = left + right
        elif isinstance(node.op, ast.Sub):
            res = left - right
        elif isinstance(node.op, ast.Mult):
            res = left * right
        elif isinstance(node.op, ast.Div):
            if right == 0:
                raise ZeroDivisionError("division by zero")
            res = left / right
        elif isinstance(node.op, ast.FloorDiv):
            if right == 0:
                raise ZeroDivisionError("division by zero")
            res = left // right
        else:
            raise ValueError("unsupported binary operator")
        if not math.isfinite(res):
            raise ValueError("non-finite result")
        return res
    if isinstance(node, ast.Call):
        if not isinstance(node.func, ast.Name) or node.func.id not in ("min", "max"):
            raise ValueError("unsupported call")
        if node.keywords or not node.args or len(node.args) > 8:
            raise ValueError("invalid call arguments")
        args = [_eval_zram_ast(arg, ram, depth + 1) for arg in node.args]
        return min(args) if node.func.id == "min" else max(args)
    raise ValueError("unsupported expression syntax")


def zram_eval_size_mib(expr: str, mem_total_mib: int) -> int | None:
    """Evaluate common ``zram-size`` expressions (MiB integer or ``ram / N``, ``min(...)``)."""
    if not isinstance(expr, str):
        return None
    cleaned = expr.strip()
    if not cleaned or len(cleaned) > 128:
        return None
    if re.fullmatch(r"[0-9]{1,12}", cleaned):
        val = int(cleaned)
        return val if val > 0 else None
    # Safe AST arithmetic evaluator restricted to ram, numbers, +, -, *, /, //, min, max.
    if "**" in cleaned or not re.fullmatch(r"[0-9.\s+\-*/(),a-zA-Z]+", cleaned):
        return None
    try:
        tree = ast.parse(cleaned, mode="eval")
        val = _eval_zram_ast(tree, float(mem_total_mib))
        if math.isfinite(val) and 0 < val <= 1_000_000_000:
            return int(round(val))
    except (SyntaxError, ValueError, ZeroDivisionError, OverflowError, RecursionError):
        return None
    return None


def _read_meminfo_bytes() -> dict[str, int]:
    out: dict[str, int] = {}
    try:
        for line in Path("/proc/meminfo").read_text(encoding="utf-8").splitlines():
            parts = line.split(":")
            if len(parts) == 2:
                val_parts = parts[1].strip().split()
                if val_parts and val_parts[0].isdigit():
                    out[parts[0].strip()] = int(val_parts[0]) * 1024
    except OSError:
        pass
    return out


def zram_live_state(disk_text: str | None = None) -> dict:
    """Read live ZRAM sysfs + zramctl telemetry and compare against ``zram-generator.conf``."""
    if disk_text is None:
        cfg = Path("/etc/systemd/zram-generator.conf")
        disk_text = cfg.read_text(encoding="utf-8", errors="replace") if cfg.is_file() else ""
    parsed_disk = zram_parse(disk_text)
    mem = _read_meminfo_bytes()
    mem_total_bytes = mem.get("MemTotal", 0)
    mem_avail_bytes = mem.get("MemAvailable", 0)
    mem_total_mib = mem_total_bytes // (1024 * 1024)

    disksize_bytes = 0
    active_algo = ""
    avail_algos: list[str] = []
    zram_dir = Path("/sys/block/zram0")
    active = zram_dir.is_dir()
    if active:
        try:
            raw_ds = (zram_dir / "disksize").read_text(encoding="utf-8").strip()
            if raw_ds.isdigit():
                disksize_bytes = int(raw_ds)
        except OSError:
            pass
        try:
            raw_alg = (zram_dir / "comp_algorithm").read_text(encoding="utf-8").strip()
            for tok in raw_alg.split():
                if tok.startswith("[") and tok.endswith("]"):
                    clean = tok[1:-1]
                    active_algo = clean
                    avail_algos.append(clean)
                else:
                    avail_algos.append(tok)
        except OSError:
            pass

    data_bytes = 0
    compr_bytes = 0
    if active and shutil.which("zramctl"):
        try:
            res = subprocess.run(
                ["zramctl", "--raw", "--bytes", "--noheadings", "--output", "NAME,ALGORITHM,DISKSIZE,DATA,COMPR"],
                capture_output=True, text=True, timeout=1.5,
            )
            if res.returncode == 0:
                for line in res.stdout.splitlines():
                    cols = line.split()
                    if len(cols) >= 5 and cols[0].endswith("zram0"):
                        if not active_algo:
                            active_algo = cols[1]
                        if cols[2].isdigit():
                            disksize_bytes = int(cols[2])
                        if cols[3].isdigit():
                            data_bytes = int(cols[3])
                        if cols[4].isdigit():
                            compr_bytes = int(cols[4])
                        break
        except (OSError, subprocess.SubprocessError):
            pass

    live_mib = disksize_bytes // (1024 * 1024)
    disk_mib = zram_eval_size_mib(parsed_disk["zram_size"], mem_total_mib) if mem_total_mib else None
    same_size = (disk_mib is None) or (abs(live_mib - disk_mib) <= 8)
    same_algo = (not active_algo) or (active_algo == parsed_disk["compression_algorithm"])
    if not active:
        sync = "absent" if not disk_text.strip() else "reboot"
    elif same_size and same_algo:
        sync = "live"
    else:
        sync = "reboot"

    can_apply_now = active and mem_avail_bytes > int(1.5 * max(data_bytes, 1))
    return {
        "active": active,
        "live_disksize_bytes": disksize_bytes,
        "live_disksize_mib": live_mib,
        "live_algo": active_algo,
        "available_algos": avail_algos or ["zstd", "lz4", "lzo-rle"],
        "data_bytes": data_bytes,
        "compr_bytes": compr_bytes,
        "mem_total_bytes": mem_total_bytes,
        "mem_available_bytes": mem_avail_bytes,
        "disk": parsed_disk,
        "disk_mib": disk_mib,
        "sync": sync,
        "can_apply_now": can_apply_now,
    }


# ---------------------------------------------------------------------------
# 2. EarlyOOM (/etc/default/earlyoom)
# ---------------------------------------------------------------------------
def _parse_regex_chips(expr: str) -> tuple[list[str], bool]:
    """Parse ``^(a|b|c)$`` into ``(['a', 'b', 'c'], True)``; fallback to raw expression."""
    cleaned = expr.strip()
    m = re.fullmatch(r"\^\(([^()]+)\)\$", cleaned)
    if m:
        items = [part.strip() for part in m.group(1).split("|") if part.strip()]
        return items, True
    if cleaned:
        return [cleaned], False
    return [], True


def _render_regex_chips(items: list[str], is_anchored: bool = True) -> str:
    cleaned = [i.strip() for i in items if i.strip()]
    if not cleaned:
        return ""
    if not is_anchored and len(cleaned) == 1:
        return cleaned[0]
    return "^(" + "|".join(cleaned) + ")$"


def _parse_pair_arg(val: str) -> tuple[str, str]:
    parts = val.split(",", 1)
    if len(parts) == 2:
        return parts[0].strip(), parts[1].strip()
    return parts[0].strip(), ""


def _parse_earlyoom_argv(argv: list[str]) -> dict:
    mem_warn, mem_kill = "10", ""
    swap_warn, swap_kill = "10", ""
    report_interval = 3600
    avoid: list[str] = []
    avoid_anchored = True
    prefer: list[str] = []
    prefer_anchored = True
    extra_args: list[str] = []

    i = 0
    while i < len(argv):
        tok = argv[i]
        if tok == "-m" and i + 1 < len(argv):
            mem_warn, mem_kill = _parse_pair_arg(argv[i + 1])
            i += 2
        elif tok == "-s" and i + 1 < len(argv):
            swap_warn, swap_kill = _parse_pair_arg(argv[i + 1])
            i += 2
        elif tok == "-r" and i + 1 < len(argv):
            try:
                report_interval = int(argv[i + 1])
            except ValueError:
                pass
            i += 2
        elif tok == "--avoid" and i + 1 < len(argv):
            avoid, avoid_anchored = _parse_regex_chips(argv[i + 1])
            i += 2
        elif tok == "--prefer" and i + 1 < len(argv):
            prefer, prefer_anchored = _parse_regex_chips(argv[i + 1])
            i += 2
        else:
            extra_args.append(tok)
            i += 1
    return {
        "mem_warn": mem_warn,
        "mem_kill": mem_kill,
        "swap_warn": swap_warn,
        "swap_kill": swap_kill,
        "report_interval": report_interval,
        "avoid": avoid,
        "avoid_anchored": avoid_anchored,
        "prefer": prefer,
        "prefer_anchored": prefer_anchored,
        "extra_args": extra_args,
    }


def _extract_earlyoom_args_str(text: str) -> str:
    for line in (text or "").splitlines():
        s = line.strip()
        if not s or s.startswith("#"):
            continue
        if s.startswith("EARLYOOM_ARGS="):
            rhs = s.split("=", 1)[1].strip()
            if len(rhs) >= 2 and rhs[0] == rhs[-1] and rhs[0] in ('"', "'"):
                return rhs[1:-1]
            return rhs
    return ""


def earlyoom_parse(text: str) -> dict:
    """Parse ``EARLYOOM_ARGS`` from ``/etc/default/earlyoom``."""
    raw = _extract_earlyoom_args_str(text)
    try:
        argv = shlex.split(raw)
    except ValueError:
        argv = raw.split()
    parsed = _parse_earlyoom_argv(argv)
    parsed["raw_args"] = raw
    return parsed


def _quote_for_double_quoted_env(arg: str) -> str:
    """Quote an argument safely for embedding inside ``EARLYOOM_ARGS="..."``."""
    if any(ch in arg for ch in ("\n", "\r", "\x00")):
        raise ValueError("EARLYOOM argument must not contain newlines or NUL bytes")
    if re.fullmatch(r"[A-Za-z0-9_.,:/+-]+", arg):
        return arg
    # Single-quote inside double quotes while neutralizing double-quote escapes
    # and shell variable/command expansion (preserving trailing regex `$` anchors).
    escaped = arg.replace("\\", "\\\\").replace('"', '\\"').replace("`", "\\`")
    escaped = re.sub(r"\$(?=[A-Za-z_({])", r"\\$", escaped)
    escaped = escaped.replace("'", "'\\''")
    return f"'{escaped}'"


def earlyoom_build_args_str(data: dict) -> str:
    """Build canonical ``EARLYOOM_ARGS`` payload string from structured dict."""
    parts: list[str] = []
    mw = str(data.get("mem_warn", "")).strip()
    mk = str(data.get("mem_kill", "")).strip()
    if mw:
        parts.extend(["-m", f"{mw},{mk}" if mk else mw])
    sw = str(data.get("swap_warn", "")).strip()
    sk = str(data.get("swap_kill", "")).strip()
    if sw:
        parts.extend(["-s", f"{sw},{sk}" if sk else sw])
    ri = data.get("report_interval")
    if ri is not None and str(ri).strip() != "":
        parts.extend(["-r", str(int(ri))])
    avoid_list = list(data.get("avoid") or [])
    if avoid_list:
        expr = _render_regex_chips(avoid_list, data.get("avoid_anchored", True))
        parts.extend(["--avoid", _quote_for_double_quoted_env(expr)])
    prefer_list = list(data.get("prefer") or [])
    if prefer_list:
        expr = _render_regex_chips(prefer_list, data.get("prefer_anchored", True))
        parts.extend(["--prefer", _quote_for_double_quoted_env(expr)])
    for extra in data.get("extra_args") or []:
        parts.append(_quote_for_double_quoted_env(str(extra)))
    return " ".join(parts)


def earlyoom_render(data: dict, orig_text: str = "") -> str:
    """Render ``/etc/default/earlyoom`` preserving comments and unrelated env vars."""
    args_str = earlyoom_build_args_str(data)
    new_line = f'EARLYOOM_ARGS="{args_str}"'
    if not orig_text.strip():
        return new_line + "\n"
    if re.search(r"^\s*EARLYOOM_ARGS=.*$", orig_text, re.MULTILINE):
        updated = re.sub(r"^\s*EARLYOOM_ARGS=.*$", lambda _m: new_line, orig_text, count=1, flags=re.MULTILINE)
        return updated.rstrip("\n") + "\n"
    return orig_text.rstrip("\n") + "\n" + new_line + "\n"


def _find_earlyoom_cmdline() -> tuple[int | None, list[str]]:
    """Read running earlyoom ``/proc/<pid>/cmdline`` without spawning subprocesses."""
    proc = Path("/proc")
    if not proc.is_dir():
        return None, []
    for entry in proc.iterdir():
        if not entry.name.isdigit():
            continue
        try:
            comm = (entry / "comm").read_text(encoding="utf-8", errors="ignore").strip()
            if comm != "earlyoom":
                continue
            raw = (entry / "cmdline").read_bytes()
            parts = [p.decode("utf-8", errors="replace") for p in raw.split(b"\x00") if p]
            if parts:
                return int(entry.name), parts[1:]
        except OSError:
            continue
    return None, []


def earlyoom_live_state(disk_text: str | None = None) -> dict:
    """Compare live ``/proc/<pid>/cmdline`` of earlyoom against ``/etc/default/earlyoom``."""
    cfg_path = Path("/etc/default/earlyoom")
    if disk_text is None:
        disk_text = cfg_path.read_text(encoding="utf-8", errors="replace") if cfg_path.is_file() else ""
    disk_parsed = earlyoom_parse(disk_text)
    try:
        disk_argv = shlex.split(disk_parsed["raw_args"])
    except ValueError:
        disk_argv = disk_parsed["raw_args"].split()

    pid, live_argv = _find_earlyoom_cmdline()
    live_parsed = _parse_earlyoom_argv(live_argv) if pid is not None else None
    if pid is None:
        sync = "absent"
        detail = "earlyoom process not running"
    elif live_argv == disk_argv:
        sync = "live"
        detail = f"PID {pid} matches /etc/default/earlyoom"
    else:
        sync = "drift"
        detail = "restart to apply"
    return {
        "pid": pid,
        "running": pid is not None,
        "live_argv": live_argv,
        "disk_argv": disk_argv,
        "live": live_parsed,
        "disk": disk_parsed,
        "sync": sync,
        "detail": detail,
    }


# ---------------------------------------------------------------------------
# 3. sched_ext (/etc/default/scx)
# ---------------------------------------------------------------------------
def scx_parse(text: str) -> dict:
    """Parse ``SCX_SCHEDULER`` and ``SCX_FLAGS`` (with 1-based line numbers) from ``/etc/default/scx``."""
    scheduler = ""
    scheduler_line: int | None = None
    flags = ""
    flags_line: int | None = None
    for lineno, line in enumerate((text or "").splitlines(), start=1):
        s = line.strip()
        if not s or s.startswith("#"):
            continue
        if s.startswith("SCX_SCHEDULER="):
            val = s.split("=", 1)[1].strip().strip('"').strip("'")
            scheduler = val
            scheduler_line = lineno
        elif s.startswith("SCX_FLAGS="):
            val = s.split("=", 1)[1].strip()
            if len(val) >= 2 and val[0] == val[-1] and val[0] in ('"', "'"):
                val = val[1:-1]
            flags = val
            flags_line = lineno
    return {
        "scheduler": scheduler,
        "scheduler_line": scheduler_line,
        "flags": flags,
        "flags_line": flags_line,
    }


_SCX_SCHED_RE = re.compile(r"^[A-Za-z0-9_.-]+$")


def _format_scx_flags_line(flags_clean: str) -> str:
    if any(ch in flags_clean for ch in ("\n", "\r", "\x00")):
        raise ValueError("SCX_FLAGS must not contain newlines or NUL bytes")
    if "'" not in flags_clean:
        return f"SCX_FLAGS='{flags_clean}'"
    return f"SCX_FLAGS={shlex.quote(flags_clean)}"


def scx_render(scheduler: str, *, flags: str | None = None, orig_text: str = "") -> str:
    """Update ``SCX_SCHEDULER`` in ``/etc/default/scx`` while preserving ``SCX_FLAGS`` and comments."""
    if not isinstance(scheduler, str) or any(ch in scheduler for ch in ("\n", "\r", "\x00")):
        raise ValueError("Invalid SCX_SCHEDULER value")
    sched_clean = scheduler.strip()
    if not _SCX_SCHED_RE.fullmatch(sched_clean):
        raise ValueError(f"Invalid SCX_SCHEDULER name: {sched_clean!r}")
    if not orig_text.strip():
        lines = [
            "# Configuration for scx.service",
            f"SCX_SCHEDULER={sched_clean}",
        ]
        if flags and flags.strip():
            lines.append(_format_scx_flags_line(flags.strip()))
        return "\n".join(lines) + "\n"

    out = orig_text
    if re.search(r"^\s*SCX_SCHEDULER=.*$", out, re.MULTILINE):
        out = re.sub(
            r"^\s*SCX_SCHEDULER=.*$",
            lambda _m: f"SCX_SCHEDULER={sched_clean}",
            out,
            count=1,
            flags=re.MULTILINE,
        )
    else:
        out = out.rstrip("\n") + f"\nSCX_SCHEDULER={sched_clean}\n"

    if flags is not None:
        if not isinstance(flags, str):
            raise ValueError("SCX_FLAGS must be a string")
        flags_clean = flags.strip()
        if flags_clean:
            new_flag_line = _format_scx_flags_line(flags_clean)
            if re.search(r"^\s*SCX_FLAGS=.*$", out, re.MULTILINE):
                out = re.sub(
                    r"^\s*SCX_FLAGS=.*$",
                    lambda _m: new_flag_line,
                    out,
                    count=1,
                    flags=re.MULTILINE,
                )
            else:
                out = out.rstrip("\n") + f"\n{new_flag_line}\n"
        else:
            out = re.sub(r"^\s*SCX_FLAGS=.*\n?", "", out, flags=re.MULTILINE)
    return out.rstrip("\n") + "\n"


# ---------------------------------------------------------------------------
# 4. Intel Arc xe Guard (read-only status probe; NEVER touches root-only sysfs)
# ---------------------------------------------------------------------------
def _boot_time_epoch() -> float | None:
    try:
        for line in Path("/proc/stat").read_text(encoding="utf-8").splitlines():
            if line.startswith("btime "):
                parts = line.split()
                if len(parts) >= 2 and parts[1].isdigit():
                    return float(int(parts[1]))
    except OSError:
        pass
    return None


def _find_arc_pci_device() -> Path | None:
    preferred = Path("/sys/bus/pci/devices/0000:03:00.0")
    if preferred.is_dir():
        try:
            if (preferred / "vendor").read_text().strip().lower() == "0x8086":
                return preferred
        except OSError:
            pass
    pci_root = Path("/sys/bus/pci/devices")
    if pci_root.is_dir():
        for dev in sorted(pci_root.iterdir()):
            try:
                vendor = (dev / "vendor").read_text().strip().lower()
                device = (dev / "device").read_text().strip().lower()
                if vendor == "0x8086" and device in ("0xe20b", "0xe20c", "0xe211", "0xe212"):
                    return dev
            except OSError:
                continue
        for dev in sorted(pci_root.iterdir()):
            drv = dev / "driver"
            if drv.exists() and drv.resolve().name == "xe":
                return dev
    return None


def _initramfs_uses_kms_modconf(mkinitcpio_path: Path | None = None) -> bool:
    """Return True when mkinitcpio HOOKS include ``kms`` or ``modconf`` (early KMS embeds modprobe.d)."""
    paths: list[Path] = []
    if mkinitcpio_path is not None:
        if mkinitcpio_path.is_file():
            paths.append(mkinitcpio_path)
    else:
        base_conf = Path("/etc/mkinitcpio.conf")
        if base_conf.is_file():
            paths.append(base_conf)
        conf_d = Path("/etc/mkinitcpio.conf.d")
        if conf_d.is_dir():
            paths.extend(sorted(p for p in conf_d.glob("*.conf") if p.is_file()))
    hooks: list[str] = []
    for cfg in paths:
        try:
            txt = cfg.read_text(encoding="utf-8", errors="replace")
        except OSError:
            continue
        for raw_line in txt.splitlines():
            line = raw_line.split("#", 1)[0].strip()
            if not line:
                continue
            m = re.match(r"^HOOKS\s*=\s*(?:\(([^)]*)\)|\"([^\"]*)\"|'([^']*)')", line)
            if m:
                body = next((g for g in m.groups() if g is not None), "")
                hooks = [tok.strip().strip("\"'") for tok in body.split() if tok.strip()]
    return bool({"kms", "modconf"} & set(hooks))


def intel_arc_guard_state(
    *,
    base: Path | None = None,
    modprobe_path: Path | None = None,
    cmdline_path: Path | None = None,
    mkinitcpio_path: Path | None = None,
) -> dict:
    """Read-only visibility snapshot of Intel Arc xe PSR, PCIe D0, cmdline, and Niri render guard."""
    modprobe_path = Path(modprobe_path) if modprobe_path is not None else Path("/etc/modprobe.d/xe-display-stability.conf")
    cmdline_file = Path(cmdline_path) if cmdline_path is not None else Path("/proc/cmdline")
    udev_path = Path("/etc/udev/rules.d/99-intel-arc-no-runtime-pm.rules")
    btime = _boot_time_epoch()
    needs_mkinitcpio = _initramfs_uses_kms_modconf(mkinitcpio_path)

    xe_cmdline: list[str] = []
    try:
        cmdline = cmdline_file.read_text(encoding="utf-8").split()
        xe_cmdline = [tok for tok in cmdline if tok.startswith("xe.")]
    except OSError:
        pass
    psr_cmdline = any(tok == "xe.enable_psr=0" for tok in xe_cmdline)

    psr_configured = False
    psr_sync = "absent"
    psr_detail = "modprobe file absent"
    if modprobe_path.is_file():
        try:
            txt = modprobe_path.read_text(encoding="utf-8", errors="replace")
            psr_configured = bool(re.search(r"^\s*options\s+xe\b.*\benable_psr=0\b", txt, re.MULTILINE))
            mtime = modprobe_path.stat().st_mtime
            if psr_configured:
                if btime is not None and mtime < btime:
                    psr_sync = "live"
                    psr_detail = (
                        "applied at module load (initramfs kms/modconf: run sudo mkinitcpio -P after editing)"
                        if needs_mkinitcpio
                        else "applied at module load"
                    )
                else:
                    psr_sync = "reboot"
                    psr_detail = (
                        "modified after boot; run sudo mkinitcpio -P before rebooting (kms/modconf initramfs)"
                        if needs_mkinitcpio
                        else "modified after boot; reboot to reload xe module"
                    )
            elif psr_cmdline:
                psr_sync = "live"
                psr_detail = "active via /proc/cmdline (xe.enable_psr=0)"
            else:
                psr_sync = "drift"
                psr_detail = (
                    "enable_psr=0 not set (after editing, run sudo mkinitcpio -P before rebooting)"
                    if needs_mkinitcpio
                    else "enable_psr=0 not set"
                )
        except OSError as err:
            psr_sync = "unknown"
            psr_detail = str(err)
    elif psr_cmdline:
        psr_sync = "live"
        psr_detail = "active via /proc/cmdline (xe.enable_psr=0)"

    udev_configured = False
    if udev_path.is_file():
        try:
            utxt = udev_path.read_text(encoding="utf-8", errors="replace")
            udev_configured = 'd3cold_allowed}=="0"' in utxt or 'd3cold_allowed}="0"' in utxt
        except OSError:
            pass

    pci_dev = _find_arc_pci_device()
    power_control = ""
    d3cold_allowed = ""
    pci_slot = pci_dev.name if pci_dev else ""
    if pci_dev is not None:
        try:
            power_control = (pci_dev / "power/control").read_text(encoding="utf-8").strip()
        except OSError:
            pass
        try:
            d3cold_allowed = (pci_dev / "d3cold_allowed").read_text(encoding="utf-8").strip()
        except OSError:
            pass

    if pci_dev is None:
        pcie_sync = "absent"
    elif power_control == "on" and d3cold_allowed == "0":
        pcie_sync = "live"
    else:
        pcie_sync = "drift"

    render_res = kdl_resolver.effective(("debug", "render-drm-device"), base=base)
    render_dev = str(render_res.value) if isinstance(render_res.value, str) else ""
    render_exists = bool(render_dev and Path(render_dev).exists())
    if not render_dev:
        render_sync = "absent"
    elif render_exists:
        render_sync = "live"
    else:
        render_sync = "drift"

    return {
        "psr_configured": psr_configured,
        "psr_cmdline": psr_cmdline,
        "psr_sync": psr_sync,
        "psr_detail": psr_detail,
        "needs_mkinitcpio": needs_mkinitcpio,
        "mkinitcpio_reminder": "sudo mkinitcpio -P" if needs_mkinitcpio else "",
        "modprobe_path": str(modprobe_path),
        "udev_configured": udev_configured,
        "udev_path": str(udev_path),
        "pci_slot": pci_slot,
        "power_control": power_control,
        "d3cold_allowed": d3cold_allowed,
        "pcie_sync": pcie_sync,
        "xe_cmdline": xe_cmdline,
        "render_drm_device": render_dev,
        "render_exists": render_exists,
        "render_line": render_res.line,
        "render_sync": render_sync,
    }


# ---------------------------------------------------------------------------
# 5. GameMode (~/.config/gamemode.ini)
# ---------------------------------------------------------------------------
def available_cpu_governors(*, sysfs_path: Path | None = None) -> list[str]:
    """Read scaling_available_governors from sysfs, falling back safely without guessing schedutil."""
    target = Path(sysfs_path) if sysfs_path is not None else Path("/sys/devices/system/cpu/cpu0/cpufreq/scaling_available_governors")
    try:
        tokens = target.read_text(encoding="utf-8").split()
        seen: list[str] = []
        for tok in tokens:
            clean = tok.strip()
            if clean and clean not in seen:
                seen.append(clean)
        if seen:
            return seen
    except OSError:
        pass
    return ["powersave", "performance"]


def _clamp_gamemode_renice(value: int) -> int:
    """Clamp GameMode ``renice`` to ``0..20`` per ``gamemoded(8)`` (negated to ``nice -N``)."""
    return max(0, min(20, int(value)))


def _clamp_gamemode_ioprio(value: int) -> int:
    return max(0, min(7, int(value)))


def gamemode_parse(text: str) -> dict:
    """Parse ``[general]``, ``[cpu]``, and read-only ``[custom]`` from ``gamemode.ini``."""
    parser = configparser.ConfigParser(interpolation=None, strict=False)
    parser.optionxform = str
    try:
        parser.read_string(text or "")
    except configparser.Error:
        pass
    gen = parser["general"] if parser.has_section("general") else {}
    cust = parser["custom"] if parser.has_section("custom") else {}

    def _int(sec, k, default):
        try:
            return int(str(sec.get(k, default)).strip())
        except ValueError:
            return default

    start_hook = cust.get("start", "").strip()
    end_hook = cust.get("end", "").strip()
    managed = "perf-set gaming" in start_hook or "perf-restore-auto" in end_hook
    return {
        "renice": _clamp_gamemode_renice(_int(gen, "renice", 10)),
        "ioprio": _clamp_gamemode_ioprio(_int(gen, "ioprio", 0)),
        "inhibit_screensaver": _int(gen, "inhibit_screensaver", 1) != 0,
        "disable_splitlock": _int(gen, "disable_splitlock", 1) != 0,
        "softrealtime": gen.get("softrealtime", "off").strip() or "off",
        "desiredgov": gen.get("desiredgov", "powersave").strip() or "powersave",
        "defaultgov": gen.get("defaultgov", "powersave").strip() or "powersave",
        "custom_start": start_hook,
        "custom_end": end_hook,
        "custom_timeout": _int(cust, "script_timeout", 10),
        "custom_managed_by_selandia": managed,
    }


def gamemode_render(data: dict, orig_text: str = "") -> str:
    """Update ``[general]`` keys in ``gamemode.ini`` while preserving ``[custom]`` and comments."""
    updates = {
        "renice": str(_clamp_gamemode_renice(int(data.get("renice", 10)))),
        "ioprio": str(_clamp_gamemode_ioprio(int(data.get("ioprio", 0)))),
        "softrealtime": str(data.get("softrealtime", "off")).strip() or "off",
        "desiredgov": str(data.get("desiredgov", "powersave")).strip() or "powersave",
        "defaultgov": str(data.get("defaultgov", "powersave")).strip() or "powersave",
    }
    if "inhibit_screensaver" in data:
        updates["inhibit_screensaver"] = "1" if data["inhibit_screensaver"] else "0"
    if "disable_splitlock" in data:
        updates["disable_splitlock"] = "1" if data["disable_splitlock"] else "0"

    if not orig_text.strip():
        lines = ["[general]"] + [f"{k}={v}" for k, v in updates.items()]
        return "\n".join(lines) + "\n"

    out_lines: list[str] = []
    in_general = False
    found_general = False
    written: set[str] = set()

    def _flush_missing():
        for k, v in updates.items():
            if k not in written:
                out_lines.append(f"{k}={v}")
                written.add(k)

    for line in orig_text.splitlines():
        s = line.strip()
        if s.startswith("[") and s.endswith("]"):
            if in_general:
                _flush_missing()
            in_general = s.lower() == "[general]"
            if in_general:
                found_general = True
            out_lines.append(line)
            continue
        if in_general and s and not s.startswith(("#", ";")) and "=" in line:
            k = line.split("=", 1)[0].strip()
            if k in updates:
                out_lines.append(f"{k}={updates[k]}")
                written.add(k)
                continue
        out_lines.append(line)

    if in_general:
        _flush_missing()
    if not found_general:
        out_lines = ["[general]"] + [f"{k}={v}" for k, v in updates.items()] + [""] + out_lines
    return "\n".join(out_lines).rstrip("\n") + "\n"


# ---------------------------------------------------------------------------
# 6. Niri window-rules-games.kdl
# ---------------------------------------------------------------------------
def games_rules_parse(text: str) -> list[dict]:
    """Parse ``window-rule`` blocks in ``conf/window-rules-games.kdl``."""
    lines = (text or "").splitlines()
    nodes = desktop_settings.parse_nodes(text or "", include_lines=True)
    rules: list[dict] = []
    idx = 0
    for node in nodes:
        if node["name"] != "window-rule":
            continue
        start_line = int(node.get("line", 1))
        # Collect immediate leading // comment line if present.
        comment = ""
        if start_line >= 2:
            prev = lines[start_line - 2].strip()
            if prev.startswith("//"):
                comment = prev.lstrip("/").strip()
        matches: list[dict[str, str]] = []
        open_fullscreen: bool | None = None
        open_floating: bool | None = None
        vrr: bool | None = None
        vrr_line: int | None = None
        for child in node.get("children") or []:
            cname = child["name"]
            if cname == "match":
                val = kdl_resolver.extract_node_value(child)
                if isinstance(val, dict):
                    matches.append({str(k): str(v) for k, v in val.items()})
            elif cname == "open-fullscreen":
                open_fullscreen = bool(kdl_resolver.extract_node_value(child))
            elif cname == "open-floating":
                open_floating = bool(kdl_resolver.extract_node_value(child))
            elif cname == "variable-refresh-rate":
                vrr = bool(kdl_resolver.extract_node_value(child))
                vrr_line = int(child.get("line", start_line))
        rules.append({
            "index": idx,
            "line": start_line,
            "comment": comment,
            "matches": matches,
            "open_fullscreen": open_fullscreen,
            "open_floating": open_floating,
            "variable_refresh_rate": vrr,
            "vrr_line": vrr_line,
        })
        idx += 1
    return rules


def _skip_kdl_comment(text: str, i: int, n: int) -> int:
    """Advance past a KDL ``//`` line comment or nested ``/* ... */`` block comment."""
    if text.startswith("//", i):
        nl = text.find("\n", i + 2)
        return n if nl == -1 else nl
    if text.startswith("/*", i):
        i += 2
        depth = 1
        while i < n and depth > 0:
            if text.startswith("/*", i):
                depth += 1
                i += 2
            elif text.startswith("*/", i):
                depth -= 1
                i += 2
            else:
                i += 1
        return i
    return i


def _skip_kdl_string(text: str, i: int, n: int) -> int:
    """Advance past a KDL quoted string or raw string (``r#*"..."#*`` or ``#+"..."#+``)."""
    return desktop_settings._scan_kdl_string(text, i, n)


def _find_window_rule_spans(text: str) -> list[tuple[int, int]]:
    """Return ``[(start_char, end_char), ...]`` spans of top-level ``window-rule { ... }`` blocks."""
    spans: list[tuple[int, int]] = []
    n = len(text)
    i = 0
    head_first: str | None = None
    head_start = -1
    slashdashed = False

    while i < n:
        ch = text[i]
        # Horizontal whitespace
        if ch in (" ", "\t", "\r"):
            i += 1
            continue
        # Statement terminator
        if ch in ("\n", ";"):
            head_first = None
            head_start = -1
            slashdashed = False
            i += 1
            continue
        # Line or block comment
        if text.startswith("//", i) or text.startswith("/*", i):
            i = _skip_kdl_comment(text, i, n)
            continue
        # Slashdash disabled node/block
        if text.startswith("/-", i):
            if head_first is None:
                slashdashed = True
            i += 2
            continue
        # Block open
        if ch == "{":
            j = i + 1
            depth = 1
            while j < n and depth > 0:
                c = text[j]
                if text.startswith("//", j) or text.startswith("/*", j):
                    j = _skip_kdl_comment(text, j, n)
                    continue
                if c == '"' or (c in ("r", "#") and (j == 0 or text[j - 1] in (" ", "\t", "\r", "\n", ";", "=", "(", "{"))):
                    nxt = _skip_kdl_string(text, j, n)
                    if nxt > j:
                        j = nxt
                        continue
                if c == "{":
                    depth += 1
                elif c == "}":
                    depth -= 1
                    if depth == 0:
                        if head_first == "window-rule" and not slashdashed and head_start >= 0:
                            spans.append((head_start, j + 1))
                        j += 1
                        break
                j += 1
            head_first = None
            head_start = -1
            slashdashed = False
            i = j
            continue
        if ch == "}":
            head_first = None
            head_start = -1
            slashdashed = False
            i += 1
            continue
        # Quoted or raw string token
        if ch == '"' or (ch in ("r", "#") and (i == 0 or text[i - 1] in (" ", "\t", "\r", "\n", ";", "=", "(", "{"))):
            nxt = _skip_kdl_string(text, i, n)
            if nxt > i:
                if head_first is None:
                    head_first = text[i:nxt]
                    head_start = i
                i = nxt
                continue
        if ch == "=":
            i += 1
            continue
        # Bare identifier / argument token (stop before delimiters, comments, or '=')
        tok_start = i
        while i < n and text[i] not in (" ", "\t", "\r", "\n", ";", "{", "}", '"', "="):
            if text.startswith("//", i) or text.startswith("/*", i):
                break
            i += 1
        tok = text[tok_start:i]
        if head_first is None and tok:
            head_first = tok
            head_start = tok_start
    return spans


def _find_kdl_node_statements(text: str, start: int, end: int) -> list[tuple[str, int, int, int | None, int | None]]:
    """Scan direct child nodes in ``text[start:end]`` ignoring comments, strings, and ``/-`` nodes.

    Returns ``(name, head_start, head_end, open_brace_idx, close_brace_idx)`` tuples.
    ``head_end`` is the end of the last non-whitespace head token before comments/terminator/``{``.
    """
    nodes: list[tuple[str, int, int, int | None, int | None]] = []
    i = start
    head_first: str | None = None
    head_start = -1
    head_end = -1
    slashdashed = False
    pending_slashdash = False

    def _flush_leaf() -> None:
        nonlocal head_first, head_start, head_end, slashdashed, pending_slashdash
        if head_first is not None and not slashdashed and head_start >= 0:
            nodes.append((head_first, head_start, head_end, None, None))
        head_first = None
        head_start = -1
        head_end = -1
        slashdashed = False
        pending_slashdash = False

    while i < end:
        ch = text[i]
        if ch in (" ", "\t", "\r"):
            i += 1
            continue
        if ch in ("\n", ";"):
            if head_first is not None:
                _flush_leaf()
            elif ch == ";":
                slashdashed = False
                pending_slashdash = False
            i += 1
            continue
        if text.startswith("//", i) or text.startswith("/*", i):
            i = _skip_kdl_comment(text, i, end)
            continue
        if text.startswith("/-", i):
            if head_first is None:
                slashdashed = True
            else:
                pending_slashdash = True
            i += 2
            continue
        if ch == "{":
            j = i + 1
            depth = 1
            close_idx = None
            while j < end and depth > 0:
                c = text[j]
                if text.startswith("//", j) or text.startswith("/*", j):
                    j = _skip_kdl_comment(text, j, end)
                    continue
                if c == '"' or (c in ("r", "#") and (j == start or text[j - 1] in (" ", "\t", "\r", "\n", ";", "=", "(", "{"))):
                    nxt = _skip_kdl_string(text, j, end)
                    if nxt > j:
                        j = nxt
                        continue
                if c == "{":
                    depth += 1
                elif c == "}":
                    depth -= 1
                    if depth == 0:
                        close_idx = j
                        j += 1
                        break
                j += 1
            if head_first is not None and not slashdashed and head_start >= 0:
                if pending_slashdash:
                    nodes.append((head_first, head_start, head_end, None, None))
                elif close_idx is not None:
                    nodes.append((head_first, head_start, head_end, i, close_idx))
            head_first = None
            head_start = -1
            head_end = -1
            slashdashed = False
            pending_slashdash = False
            i = j
            continue
        if ch == "}":
            _flush_leaf()
            i += 1
            continue
        if ch == '"' or (ch in ("r", "#") and (i == start or text[i - 1] in (" ", "\t", "\r", "\n", ";", "=", "(", "{"))):
            nxt = _skip_kdl_string(text, i, end)
            if nxt > i:
                if head_first is None:
                    head_first = text[i:nxt]
                    head_start = i
                head_end = nxt
                pending_slashdash = False
                i = nxt
                continue
        if ch == "=":
            head_end = i + 1
            i += 1
            continue
        tok_start = i
        while i < end and text[i] not in (" ", "\t", "\r", "\n", ";", "{", "}", '"', "="):
            if text.startswith("//", i) or text.startswith("/*", i):
                break
            i += 1
        tok = text[tok_start:i]
        if tok:
            if head_first is None:
                head_first = tok
                head_start = tok_start
            head_end = i
            pending_slashdash = False
    _flush_leaf()
    return nodes


def games_rules_set_vrr(text: str, rule_index: int, enabled: bool) -> str:
    """Toggle ``variable-refresh-rate`` inside rule ``rule_index`` while preserving all formatting."""
    spans = _find_window_rule_spans(text)
    if rule_index < 0 or rule_index >= len(spans):
        raise IndexError(f"Game window-rule index out of range: {rule_index}")
    s, e = spans[rule_index]
    block = text[s:e]
    open_brace = -1
    for name, _hs, _he, ob, cb in _find_kdl_node_statements(block, 0, len(block)):
        if name == "window-rule" and ob is not None and cb is not None:
            open_brace = ob
            close_brace = cb
            break
    if open_brace == -1:
        raise ValueError(f"Malformed window-rule block at index {rule_index}")
    val_str = "true" if enabled else "false"
    vrr_node = next(
        (item for item in _find_kdl_node_statements(block, open_brace + 1, close_brace)
         if item[0] == "variable-refresh-rate"),
        None,
    )
    if vrr_node is not None:
        _name, hs, he, _ob, cb = vrr_node
        end_pos = (cb + 1) if cb is not None else he
        new_block = block[:hs] + f"variable-refresh-rate {val_str}" + block[end_pos:]
    else:
        before = block[:close_brace]
        if "\n" in block:
            before_trimmed = before.rstrip("\n")
            new_block = f"{before_trimmed}\n    variable-refresh-rate {val_str}\n" + block[close_brace:]
        else:
            sep = "" if before.rstrip(" \t").endswith(("{", ";")) else "; "
            new_block = before.rstrip(" \t") + f"{sep} variable-refresh-rate {val_str} " + block[close_brace:]
    return text[:s] + new_block + text[e:]


def _kdl_escape_regex(pattern: str) -> str:
    if any(ch in pattern for ch in ("\n", "\r", "\x00")):
        raise ValueError("KDL regex pattern must not contain newlines or NUL bytes")
    if "\\" in pattern:
        hashes = 1
        while ('"' + ("#" * hashes)) in pattern:
            hashes += 1
        fence = "#" * hashes
        return f'r{fence}"{pattern}"{fence}'
    return '"' + pattern.replace("\\", "\\\\").replace('"', '\\"') + '"'


def games_rules_add_rule(text: str, *, app_id: str, title: str = "",
                         open_fullscreen: bool = True, open_floating: bool = False,
                         variable_refresh_rate: bool = True, comment: str = "") -> str:
    """Append a well-formed Niri ``window-rule`` block to ``window-rules-games.kdl``."""
    if any(ch in app_id for ch in ("\n", "\r", "\x00")) or any(ch in title for ch in ("\n", "\r", "\x00")):
        raise ValueError("Game rule match patterns must not contain newlines or NUL bytes")
    app_clean = app_id.strip()
    title_clean = title.strip()
    if not app_clean and not title_clean:
        raise ValueError("Game rule requires at least app-id or title match")
    match_parts = ["    match"]
    if app_clean:
        match_parts.append(f"app-id={_kdl_escape_regex(app_clean)}")
    if title_clean:
        match_parts.append(f"title={_kdl_escape_regex(title_clean)}")
    lines: list[str] = []
    comment_clean = " ".join(str(comment or "").replace("\x00", " ").splitlines()).strip()
    if comment_clean:
        lines.append(f"// {comment_clean}")
    lines.append("window-rule {")
    lines.append(" ".join(match_parts))
    lines.append(f"    open-fullscreen {'true' if open_fullscreen else 'false'}")
    if open_floating:
        lines.append("    open-floating true")
    lines.append(f"    variable-refresh-rate {'true' if variable_refresh_rate else 'false'}")
    lines.append("}")
    base_txt = text.rstrip("\n")
    sep = "\n\n" if base_txt else ""
    return base_txt + sep + "\n".join(lines) + "\n"


# ---------------------------------------------------------------------------
# 7. Niri layout.kdl structured editor (preset widths, shadow, tab-indicator)
# ---------------------------------------------------------------------------
def _is_finite_number(v: object) -> bool:
    return isinstance(v, (int, float)) and not isinstance(v, bool) and math.isfinite(float(v))


def layout_parse(text: str) -> dict:
    """Parse ``preset-column-widths``, ``shadow``, and ``tab-indicator`` geometry from ``layout.kdl``."""
    presets: list[float] = []
    shadow = {"on": True, "softness": 40, "spread": 3, "offset_x": 0, "offset_y": 12, "color": "#00000072"}
    tab_ind = {"position": "top", "gaps_between_tabs": 6, "corner_radius": 4}

    nodes = desktop_settings.parse_nodes(text or "", include_lines=True)
    for node in nodes:
        if node["name"] != "layout":
            continue
        for child in node.get("children") or []:
            cname = child["name"]
            if cname == "preset-column-widths":
                for item in child.get("children") or []:
                    if item["name"] == "proportion":
                        v = kdl_resolver.extract_node_value(item)
                        if _is_finite_number(v):
                            presets.append(round(float(v), 5))
            elif cname == "shadow":
                for item in child.get("children") or []:
                    iname = item["name"]
                    if iname == "on":
                        shadow["on"] = True
                    elif iname == "off":
                        shadow["on"] = False
                    elif iname == "softness":
                        v = kdl_resolver.extract_node_value(item)
                        if _is_finite_number(v):
                            shadow["softness"] = int(v)
                    elif iname == "spread":
                        v = kdl_resolver.extract_node_value(item)
                        if _is_finite_number(v):
                            shadow["spread"] = int(v)
                    elif iname == "offset":
                        v = kdl_resolver.extract_node_value(item)
                        if isinstance(v, dict):
                            if _is_finite_number(v.get("x")):
                                shadow["offset_x"] = int(v["x"])
                            if _is_finite_number(v.get("y")):
                                shadow["offset_y"] = int(v["y"])
                    elif iname == "color":
                        v = kdl_resolver.extract_node_value(item)
                        if isinstance(v, str):
                            shadow["color"] = v
            elif cname == "tab-indicator":
                for item in child.get("children") or []:
                    iname = item["name"]
                    if iname == "position":
                        v = kdl_resolver.extract_node_value(item)
                        if isinstance(v, str):
                            tab_ind["position"] = v
                    elif iname == "gaps-between-tabs":
                        v = kdl_resolver.extract_node_value(item)
                        if _is_finite_number(v):
                            tab_ind["gaps_between_tabs"] = int(v)
                    elif iname == "corner-radius":
                        v = kdl_resolver.extract_node_value(item)
                        if _is_finite_number(v):
                            tab_ind["corner_radius"] = int(v)
    return {
        "preset_column_widths": presets or [0.25, 0.33333, 0.5, 0.66667, 0.75, 1.0],
        "shadow": shadow,
        "tab_indicator": tab_ind,
    }


def _replace_named_block(text: str, block_name: str, replacement: str) -> str:
    """Replace ``block_name { ... }`` inside ``layout { ... }`` using comment/string-aware scanning."""
    top_nodes = _find_kdl_node_statements(text, 0, len(text))
    layout_node = next(
        (item for item in top_nodes if item[0] == "layout" and item[3] is not None and item[4] is not None),
        None,
    )
    if layout_node is not None:
        _lname, _lhs, _lhe, lob, lcb = layout_node
        children = _find_kdl_node_statements(text, lob + 1, lcb)
        hit = next((c for c in children if c[0] == block_name and c[3] is not None and c[4] is not None), None)
        if hit is not None:
            _cname, hs, _he, _ob, cb = hit
            line_start = text.rfind("\n", 0, hs) + 1
            if text[line_start:hs].strip(" \t") == "":
                return text[:line_start] + replacement + text[cb + 1:]
            return text[:hs] + replacement.lstrip(" \t") + text[cb + 1:]
        before = text[:lcb].rstrip("\n")
        return before + "\n" + replacement + "\n" + text[lcb:]
    hit = next((item for item in top_nodes if item[0] == block_name and item[3] is not None and item[4] is not None), None)
    if hit is not None:
        _cname, hs, _he, _ob, cb = hit
        line_start = text.rfind("\n", 0, hs) + 1
        if text[line_start:hs].strip(" \t") == "":
            return text[:line_start] + replacement + text[cb + 1:]
        return text[:hs] + replacement.lstrip(" \t") + text[cb + 1:]
    return text.rstrip("\n") + "\n" + replacement + "\n"


def _fmt_kdl_float(v: float) -> str:
    txt = f"{float(v):.5f}".rstrip("0")
    return txt + "0" if txt.endswith(".") else txt


def layout_render(data: dict, orig_text: str = "") -> str:
    """Update ``preset-column-widths``, ``shadow`` and ``tab-indicator`` geometry in ``layout.kdl``."""
    presets = [max(0.1, min(1.0, float(v))) for v in (data.get("preset_column_widths") or [0.25, 0.33333, 0.5, 0.66667, 0.75, 1.0])]
    sh = data.get("shadow") or {}
    ti = data.get("tab_indicator") or {}

    preset_lines = ["    preset-column-widths {"] + [f"        proportion {_fmt_kdl_float(v)}" for v in presets] + ["    }"]
    preset_block = "\n".join(preset_lines)

    sh_on = "on" if sh.get("on", True) else "off"
    sh_soft = max(0, min(100, int(sh.get("softness", 40))))
    sh_spread = max(0, min(32, int(sh.get("spread", 3))))
    sh_ox = max(-40, min(40, int(sh.get("offset_x", 0))))
    sh_oy = max(-40, min(40, int(sh.get("offset_y", 12))))
    sh_col = str(sh.get("color", "#00000072")).strip() or "#00000072"
    if any(ch in sh_col for ch in ("\n", "\r", "\x00", '"', "\\")):
        raise ValueError("Invalid shadow color string")
    shadow_block = "\n".join([
        "    shadow {",
        f"        {sh_on}",
        f"        softness {sh_soft}",
        f"        spread {sh_spread}",
        f"        offset x={sh_ox} y={sh_oy}",
        f'        color "{sh_col}"',
        "    }",
    ])

    ti_pos = str(ti.get("position", "top"))
    if ti_pos not in ("top", "bottom", "left", "right"):
        ti_pos = "top"
    ti_gaps = max(0, min(32, int(ti.get("gaps_between_tabs", 6))))
    ti_rad = max(0, min(24, int(ti.get("corner_radius", 4))))
    tab_block = "\n".join([
        "    tab-indicator {",
        f'        position "{ti_pos}"',
        f"        gaps-between-tabs {ti_gaps}",
        f"        corner-radius {ti_rad}",
        "    }",
    ])

    base_txt = orig_text or "layout {\n}\n"
    out = _replace_named_block(base_txt, "preset-column-widths", preset_block)
    out = _replace_named_block(out, "shadow", shadow_block)
    out = _replace_named_block(out, "tab-indicator", tab_block)
    return out.rstrip("\n") + "\n"


# ---------------------------------------------------------------------------
# 8. Niri input.kdl structured helpers (cursor theme)
# ---------------------------------------------------------------------------
def input_parse(text: str) -> dict:
    """Parse key cursor & device values from ``conf/input.kdl``."""
    out = {
        "xcursor_theme": "",
        "xcursor_size": 24,
        "repeat_delay": 250,
        "repeat_rate": 40,
        "mouse_accel_profile": "flat",
        "touchpad_tap": False,
        "touchpad_dwt": False,
        "touchpad_natural_scroll": False,
    }
    for node in desktop_settings.parse_nodes(text or "", include_lines=True):
        if node["name"] == "cursor":
            for c in node.get("children") or []:
                if c["name"] == "xcursor-theme":
                    v = kdl_resolver.extract_node_value(c)
                    if isinstance(v, str):
                        out["xcursor_theme"] = v
                elif c["name"] == "xcursor-size":
                    v = kdl_resolver.extract_node_value(c)
                    if _is_finite_number(v):
                        out["xcursor_size"] = int(v)
        elif node["name"] == "input":
            for c in node.get("children") or []:
                if c["name"] == "keyboard":
                    for k in c.get("children") or []:
                        if k["name"] == "repeat-delay":
                            v = kdl_resolver.extract_node_value(k)
                            if _is_finite_number(v):
                                out["repeat_delay"] = int(v)
                        elif k["name"] == "repeat-rate":
                            v = kdl_resolver.extract_node_value(k)
                            if _is_finite_number(v):
                                out["repeat_rate"] = int(v)
                elif c["name"] == "mouse":
                    for m in c.get("children") or []:
                        if m["name"] == "accel-profile":
                            v = kdl_resolver.extract_node_value(m)
                            if isinstance(v, str):
                                out["mouse_accel_profile"] = v
                elif c["name"] == "touchpad":
                    for t in c.get("children") or []:
                        if t["name"] == "tap":
                            out["touchpad_tap"] = True
                        elif t["name"] == "dwt":
                            out["touchpad_dwt"] = True
                        elif t["name"] == "natural-scroll":
                            out["touchpad_natural_scroll"] = True
    return out


def input_set_cursor_theme(text: str, theme: str) -> str:
    """Update ``cursor { xcursor-theme "..." }`` inside ``conf/input.kdl`` safely."""
    if not isinstance(theme, str) or any(ord(ch) < 0x20 or ord(ch) == 0x7F or ch == "\\" for ch in theme):
        raise ValueError("Cursor theme name contains invalid characters")
    clean = theme.strip().replace('"', "")
    if not clean:
        raise ValueError("Cursor theme name cannot be empty")
    top_nodes = _find_kdl_node_statements(text, 0, len(text))
    cursor_node = next(
        (item for item in top_nodes if item[0] == "cursor" and item[3] is not None and item[4] is not None),
        None,
    )
    if cursor_node is not None:
        _name, _hs, _he, ob, cb = cursor_node
        children = _find_kdl_node_statements(text, ob + 1, cb)
        theme_node = next((c for c in children if c[0] == "xcursor-theme"), None)
        if theme_node is not None:
            _tn, ths, the, _tob, tcb = theme_node
            end_pos = (tcb + 1) if tcb is not None else the
            out = text[:ths] + f'xcursor-theme "{clean}"' + text[end_pos:]
            return out.rstrip("\n") + "\n"
        out = text[:ob + 1] + f'\n    xcursor-theme "{clean}"' + text[ob + 1:]
        return out.rstrip("\n") + "\n"
    base_txt = text.rstrip("\n")
    sep = "\n\n" if base_txt else ""
    return f'{base_txt}{sep}cursor {{\n    xcursor-theme "{clean}"\n}}\n'
