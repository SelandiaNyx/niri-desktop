"""Internal Waydroid LXC container GPU inspection, atomic patching, and command generation."""
from __future__ import annotations

import os
from pathlib import Path
import re
import stat as _stat
import subprocess
from typing import Callable

import io_utils
import _sys_common

PCI_SLOT_RE = re.compile(r"^[0-9a-fA-F]{4}:[0-9a-fA-F]{2}:[0-9a-fA-F]{2}\.[0-7]$")
RENDER_NODE_RE = re.compile(r"^/dev/dri/renderD[0-9]+$")
_PIN_PREFERRED_RE = re.compile(
    r"preferred\s*=\s*[^\n]*?pci-([0-9a-fA-F]{4}:[0-9a-fA-F]{2}:[0-9a-fA-F]{2}\.[0-7])-render"
)
_PIN_ANY_RE = re.compile(
    r"pci-([0-9a-fA-F]{4}:[0-9a-fA-F]{2}:[0-9a-fA-F]{2}\.[0-7])-render"
)
_PIN_SUB_PREFERRED_RE = re.compile(r"(preferred\s*=\s*[^\n]*?)pci-[0-9a-fA-F:.]+-render")
_PIN_SUB_ANY_RE = re.compile(r"pci-[0-9a-fA-F:.]+-render")
_CFG_DRM_RE = re.compile(r"(?m)^\s*drm_device\s*=\s*(\S+)")
_CFG_DRM_LINE_RE = re.compile(r"(?m)^\s*drm_device\s*=.*$")
_PROP_GRALLOC_RE = re.compile(r"(?m)^\s*gralloc\.gbm\.device\s*=\s*(\S+)")
_PROP_GRALLOC_LINE_RE = re.compile(r"(?m)^\s*gralloc\.gbm\.device\s*=.*$")
_PROP_VULKAN_LINE_RE = re.compile(r"(?m)^\s*ro\.hardware\.vulkan\s*=.*$")
_LXC_RENDER_RE = re.compile(r"(?m)^\s*lxc\.mount\.entry\s*=\s*(/dev/dri/renderD\d+)\b")
_LXC_RENDER_LINE_RE = re.compile(r"^\s*lxc\.mount\.entry\s*=\s*/dev/dri/renderD\d+\b")

DEFAULT_WAYDROID_PIN_SCRIPT = Path("/usr/local/libexec/waydroid-pin-arc-gpu.sh")
WAYDROID_WATCH_PATHS = (
    Path("/var/lib/waydroid/waydroid.cfg"),
    Path("/var/lib/waydroid/waydroid_base.prop"),
    Path("/var/lib/waydroid/lxc/waydroid/config_nodes"),
    DEFAULT_WAYDROID_PIN_SCRIPT,
)

WAYDROID_VERIFY_DEVICE_CMD = "sudo waydroid shell getprop gralloc.gbm.device"
WAYDROID_VERIFY_RENDERER_CMD = 'sudo waydroid shell dumpsys SurfaceFlinger | grep -E "GLES|Vulkan"'
WAYDROID_VERIFY_COMMAND = f"{WAYDROID_VERIFY_DEVICE_CMD} && {WAYDROID_VERIFY_RENDERER_CMD}"


def extract_pin_slot(text: str) -> str:
    match = _PIN_PREFERRED_RE.search(text) or _PIN_ANY_RE.search(text)
    return match.group(1).lower() if match else ""


def py_dq(value: str) -> str:
    """Return a Python double-quoted string literal free of single quotes and ``\\\\``."""
    out: list[str] = ['"']
    for ch in str(value):
        if ch == '"':
            out.append(r"\x22")
        elif ch == "'":
            out.append(r"\x27")
        elif ch == "\\":
            out.append(r"\x5c")
        elif ch == "\n":
            out.append(r"\n")
        elif ch == "\r":
            out.append(r"\r")
        elif ch == "\t":
            out.append(r"\t")
        elif ord(ch) < 0x20:
            out.append(f"\\x{ord(ch):02x}")
        else:
            out.append(ch)
    out.append('"')
    return "".join(out)


def validate_waydroid_target(target_gpu: dict) -> tuple[str, str, str, str, str]:
    if not isinstance(target_gpu, dict):
        raise ValueError(f"Invalid target GPU specification: {target_gpu!r}")
    raw_slot = target_gpu.get("pci_slot")
    slot = raw_slot.strip() if isinstance(raw_slot, str) else ""
    if not PCI_SLOT_RE.match(slot):
        raise ValueError(f"Invalid target GPU PCI slot: {raw_slot!r}")
    raw_node = target_gpu.get("render_node")
    node = raw_node.strip() if isinstance(raw_node, str) else ""
    if not RENDER_NODE_RE.fullmatch(node):
        raise ValueError(f"Invalid target GPU render node: {raw_node!r}")
    vendor_id = str(target_gpu.get("vendor_id") or "").strip().lower().removeprefix("0x")
    vulkan_hal = {"8086": "intel", "1002": "radeon"}.get(vendor_id, "")
    rel = node.lstrip("/")
    name = str(target_gpu.get("name") or slot).strip()
    return slot, node, rel, vulkan_hal, name


def verify_waydroid_pin_trust(pin_script: Path) -> None:
    st = os.lstat(pin_script)
    if _stat.S_ISLNK(st.st_mode) or not _stat.S_ISREG(st.st_mode):
        raise RuntimeError(f"Refusing symlink or non-regular Waydroid pin hook: {pin_script}")
    if os.geteuid() == 0 or pin_script == DEFAULT_WAYDROID_PIN_SCRIPT:
        if st.st_uid != 0 or (st.st_mode & 0o022):
            raise RuntimeError(f"Refusing non-root or group/world-writable Waydroid pin hook: {pin_script}")


def read_waydroid_gpu_status(
    gpus: list[dict] | None,
    *,
    discover_fn: Callable[[], list[dict]],
    which_fn: Callable[[str], str | None],
    cfg_path: Path = Path("/var/lib/waydroid/waydroid.cfg"),
    pin_script: Path = DEFAULT_WAYDROID_PIN_SCRIPT,
    base_prop_path: Path | None = None,
    prop_path: Path | None = None,
    config_nodes_path: Path | None = None,
) -> dict:
    """Inspect all Waydroid GPU config files & pin hook and detect drift/mismatches."""
    wd_dir = cfg_path.parent
    b_prop = base_prop_path if base_prop_path is not None else (wd_dir / "waydroid_base.prop")
    r_prop = prop_path if prop_path is not None else (wd_dir / "waydroid.prop")
    c_nodes = config_nodes_path if config_nodes_path is not None else (wd_dir / "lxc/waydroid/config_nodes")

    installed = bool(which_fn("waydroid") or cfg_path.exists() or b_prop.exists() or c_nodes.exists())
    if not installed:
        return {
            "installed": False,
            "drm_device": "",
            "cfg_device": "",
            "base_prop_device": "",
            "prop_device": "",
            "config_nodes_device": "",
            "pin_slot": "",
            "config_mismatch": False,
            "gpu": None,
            "has_pin_hook": False,
        }

    cfg_device = ""
    if cfg_path.is_file():
        m = _CFG_DRM_RE.search(_sys_common.read_text_quiet(cfg_path, errors="ignore"))
        if m:
            cfg_device = m.group(1).strip()

    base_prop_device = ""
    if b_prop.is_file():
        m = _PROP_GRALLOC_RE.search(_sys_common.read_text_quiet(b_prop, errors="ignore"))
        if m:
            base_prop_device = m.group(1).strip()

    prop_device = ""
    if r_prop.is_file():
        m = _PROP_GRALLOC_RE.search(_sys_common.read_text_quiet(r_prop, errors="ignore"))
        if m:
            prop_device = m.group(1).strip()

    config_nodes_device = ""
    config_nodes_all: list[str] = []
    if c_nodes.is_file():
        config_nodes_all = _LXC_RENDER_RE.findall(_sys_common.read_text_quiet(c_nodes, errors="ignore"))
        if config_nodes_all:
            config_nodes_device = config_nodes_all[0].strip()

    has_pin_hook = pin_script.is_file()
    pin_slot = extract_pin_slot(_sys_common.read_text_quiet(pin_script, errors="ignore")) if has_pin_hook else ""

    # Runtime precedence: LXC only mounts config_nodes; Android gralloc reads waydroid_base.prop -> waydroid.prop.
    drm_device = config_nodes_device or base_prop_device or prop_device or cfg_device

    devices = gpus if gpus is not None else discover_fn()
    matched = next((g for g in devices if drm_device and g.get("render_node") == drm_device), None)

    present_nodes = [d for d in (config_nodes_device, base_prop_device, prop_device, cfg_device) if d]
    config_mismatch = len(set(present_nodes)) > 1 or len(set(config_nodes_all)) > 1
    if drm_device:
        if c_nodes.is_file() and not config_nodes_device:
            config_mismatch = True
        if b_prop.is_file() and not base_prop_device:
            config_mismatch = True
    if has_pin_hook and pin_slot:
        pin_gpu = next((g for g in devices if str(g.get("pci_slot", "")).lower() == pin_slot), None)
        if matched is not None and str(matched.get("pci_slot", "")).lower() != pin_slot:
            config_mismatch = True
        elif pin_gpu is not None and drm_device and pin_gpu.get("render_node") and pin_gpu["render_node"] != drm_device:
            config_mismatch = True

    return {
        "installed": True,
        "drm_device": drm_device,
        "cfg_device": cfg_device,
        "base_prop_device": base_prop_device,
        "prop_device": prop_device,
        "config_nodes_device": config_nodes_device,
        "pin_slot": pin_slot,
        "config_mismatch": config_mismatch,
        "gpu": matched,
        "has_pin_hook": has_pin_hook,
    }


def _rewrite_waydroid_cfg(text: str, node: str) -> str:
    if _CFG_DRM_LINE_RE.search(text):
        return _CFG_DRM_LINE_RE.sub(f"drm_device = {node}", text)
    out: list[str] = []
    inserted = False
    for ln in text.splitlines():
        out.append(ln)
        if not inserted and ln.strip() == "[waydroid]":
            out.append(f"drm_device = {node}")
            inserted = True
    if not inserted:
        out = ["[waydroid]", f"drm_device = {node}"] + out
    return "\n".join(out) + "\n"


def _rewrite_waydroid_prop(text: str, node: str, vulkan_hal: str) -> str:
    if _PROP_GRALLOC_LINE_RE.search(text):
        text = _PROP_GRALLOC_LINE_RE.sub(f"gralloc.gbm.device={node}", text)
    else:
        text = (text.rstrip("\n") + "\n" if text.strip() else "") + f"gralloc.gbm.device={node}\n"
    if vulkan_hal:
        if _PROP_VULKAN_LINE_RE.search(text):
            text = _PROP_VULKAN_LINE_RE.sub(f"ro.hardware.vulkan={vulkan_hal}", text)
        else:
            text = (text.rstrip("\n") + "\n" if text.strip() else "") + f"ro.hardware.vulkan={vulkan_hal}\n"
    return text


def _rewrite_config_nodes(text: str, node: str, rel: str) -> str:
    entry = f"lxc.mount.entry = {node} {rel} none bind,create=file,optional 0 0"
    out_nodes: list[str] = []
    done = False
    for ln in text.splitlines():
        if _LXC_RENDER_LINE_RE.match(ln):
            if not done:
                out_nodes.append(entry)
                done = True
        else:
            out_nodes.append(ln)
    if not done:
        out_nodes.append(entry)
    return "\n".join(out_nodes) + "\n"


def _verify_patched_files(
    waydroid_dir: Path,
    pin_script: Path,
    pin_token: str,
    node: str,
) -> list[str]:
    cfg = waydroid_dir / "waydroid.cfg"
    nodes = waydroid_dir / "lxc/waydroid/config_nodes"
    checked: list[str] = []
    errors: list[str] = []
    if pin_script.is_file():
        if pin_token in pin_script.read_text(encoding="utf-8"):
            checked.append(pin_script.name)
        else:
            errors.append(f"{pin_script} does not contain {pin_token}")
    if cfg.is_file():
        m = _CFG_DRM_RE.search(cfg.read_text(encoding="utf-8"))
        if m and m.group(1) == node:
            checked.append("waydroid.cfg")
        else:
            errors.append(f"waydroid.cfg drm_device mismatch: {m.group(1) if m else None}")
    for prop_name in ("waydroid_base.prop", "waydroid.prop"):
        prop = waydroid_dir / prop_name
        if prop.is_file():
            m = _PROP_GRALLOC_RE.search(prop.read_text(encoding="utf-8"))
            if m and m.group(1) == node:
                checked.append(prop_name)
            else:
                errors.append(f"{prop_name} gralloc.gbm.device mismatch: {m.group(1) if m else None}")
    if nodes.is_file():
        found = _LXC_RENDER_RE.findall(nodes.read_text(encoding="utf-8"))
        if found == [node]:
            checked.append("config_nodes")
        else:
            errors.append(f"config_nodes renderD mismatch: {found}")
    if errors:
        raise RuntimeError("; ".join(errors))
    return checked


def patch_waydroid_gpu_files(
    target_gpu: dict,
    *,
    waydroid_dir: Path = Path("/var/lib/waydroid"),
    pin_script: Path = DEFAULT_WAYDROID_PIN_SCRIPT,
    run_pin_script: bool = False,
    run_fn: Callable[..., object] = subprocess.run,
) -> dict:
    """Atomically patch and verify all Waydroid GPU files + optional pin hook with full rollback."""
    slot, node, rel, vulkan_hal, _name = validate_waydroid_target(target_gpu)
    pin_token = f"pci-{slot}-render"
    backups: list[tuple[Path, bytes, int]] = []

    def _safe_replace(path: Path, text: str) -> None:
        io_utils.ensure_regular_or_absent(path)
        st = os.lstat(path)
        mode = _stat.S_IMODE(st.st_mode) or 0o644
        backups.append((path, path.read_bytes(), mode))
        io_utils.atomic_write_text(path, text, mode=mode, fsync_dir=True)

    cfg = waydroid_dir / "waydroid.cfg"
    nodes = waydroid_dir / "lxc/waydroid/config_nodes"

    try:
        if pin_script.is_file() or pin_script.is_symlink():
            verify_waydroid_pin_trust(pin_script)
            pt = pin_script.read_text(encoding="utf-8")
            pt_new, n = _PIN_SUB_PREFERRED_RE.subn(r"\g<1>" + pin_token, pt, count=1)
            if n == 0:
                pt_new, n = _PIN_SUB_ANY_RE.subn(pin_token, pt, count=1)
            if n == 0:
                raise RuntimeError(f"{pin_script} does not contain a pci-*-render token to update")
            _safe_replace(pin_script, pt_new)
            if run_pin_script:
                run_fn([str(pin_script)], check=True, timeout=30)

        if cfg.is_file() or cfg.is_symlink():
            io_utils.ensure_regular_or_absent(cfg)
            _safe_replace(cfg, _rewrite_waydroid_cfg(cfg.read_text(encoding="utf-8"), node))

        for prop_name in ("waydroid_base.prop", "waydroid.prop"):
            prop = waydroid_dir / prop_name
            if not (prop.is_file() or prop.is_symlink()):
                continue
            io_utils.ensure_regular_or_absent(prop)
            _safe_replace(prop, _rewrite_waydroid_prop(prop.read_text(encoding="utf-8"), node, vulkan_hal))

        if nodes.is_file() or nodes.is_symlink():
            io_utils.ensure_regular_or_absent(nodes)
            _safe_replace(nodes, _rewrite_config_nodes(nodes.read_text(encoding="utf-8"), node, rel))

        checked = _verify_patched_files(waydroid_dir, pin_script, pin_token, node)
    except BaseException:
        for orig_path, orig_bytes, orig_mode in reversed(backups):
            try:
                io_utils.atomic_write_bytes(orig_path, orig_bytes, mode=orig_mode, fsync_dir=True)
            except OSError as err:
                _sys_common.debug_log(__name__, f"rollback {orig_path}", err)
        raise

    return {"slot": slot, "node": node, "pin_token": pin_token, "checked": checked}


def build_waydroid_gpu_switch_command(
    target_gpu: dict,
    *,
    pin_script: Path = DEFAULT_WAYDROID_PIN_SCRIPT,
    waydroid_dir: Path = Path("/var/lib/waydroid"),
    use_sudo: bool = True,
    manage_service: bool = True,
    run_pin_script: bool | None = None,
) -> str:
    """Build a single-sudo, bash+fish-safe root command to switch Waydroid's GPU render node."""
    slot, node, rel, vulkan_hal, gpu_name = validate_waydroid_target(target_gpu)
    pin_token = f"pci-{slot}-render"
    should_run_pin = (waydroid_dir == Path("/var/lib/waydroid")) if run_pin_script is None else bool(run_pin_script)

    script_lines = [
        "from pathlib import Path",
        "import os, re, stat, subprocess, tempfile",
        f"slot = {py_dq(slot)}",
        f"node = {py_dq(node)}",
        f"rel = {py_dq(rel)}",
        f"hal = {py_dq(vulkan_hal)}",
        f"name = {py_dq(gpu_name)}",
        f"pin_token = {py_dq(pin_token)}",
        f"pin = Path({py_dq(str(pin_script))})",
        f"wd = Path({py_dq(str(waydroid_dir))})",
        f"manage_svc = {bool(manage_service)!r}",
        f"run_pin = {bool(should_run_pin)!r}",
        'svc = "waydroid-container.service"',
        "backups = []",
        "def _write_bytes(p, raw, mode):",
        '    fd, tmp = tempfile.mkstemp(prefix=f".{p.name}.", suffix=".tmp", dir=str(p.parent))',
        "    try:",
        '        with os.fdopen(fd, "wb") as fh:',
        "            fd = -1",
        "            fh.write(raw)",
        "            fh.flush()",
        "            os.fsync(fh.fileno())",
        "            os.fchmod(fh.fileno(), mode)",
        "        os.replace(tmp, p)",
        "    except BaseException:",
        "        if fd >= 0:",
        "            os.close(fd)",
        "        try:",
        "            os.unlink(tmp)",
        "        except OSError:",
        "            pass",
        "        raise",
        "def _aw(p, txt):",
        "    st = os.lstat(p)",
        "    if stat.S_ISLNK(st.st_mode) or not stat.S_ISREG(st.st_mode):",
        '        raise SystemExit(f"[ERROR] Refusing symlink or non-regular file: {p}")',
        "    mode = stat.S_IMODE(st.st_mode) or 0o644",
        "    backups.append((p, p.read_bytes(), mode))",
        '    _write_bytes(p, txt.encode("utf-8"), mode)',
        "if manage_svc:",
        '    subprocess.run(["systemctl", "stop", svc], check=False, timeout=30)',
        'cfg = wd / "waydroid.cfg"',
        'nodes = wd / "lxc/waydroid/config_nodes"',
        "try:",
        "    if pin.is_file() or pin.is_symlink():",
        "        pst = os.lstat(pin)",
        "        if stat.S_ISLNK(pst.st_mode) or not stat.S_ISREG(pst.st_mode):",
        '            raise SystemExit(f"[ERROR] Refusing untrusted pin hook: {pin}")',
        '        if (os.geteuid() == 0 or str(pin) == "/usr/local/libexec/waydroid-pin-arc-gpu.sh") and (pst.st_uid != 0 or (pst.st_mode & 0o022)):',
        '            raise SystemExit(f"[ERROR] Refusing non-root or writable pin hook: {pin}")',
        '        pt = pin.read_text(encoding="utf-8")',
        '        pt_new, n = re.subn(r"(preferred\\s*=\\s*[^\\n]*?)pci-[0-9a-fA-F:.]+-render", r"\\g<1>" + pin_token, pt, count=1)',
        "        if n == 0:",
        '            pt_new, n = re.subn(r"pci-[0-9a-fA-F:.]+-render", pin_token, pt, count=1)',
        "        if n == 0:",
        '            raise SystemExit(f"[ERROR] {pin} missing pci-*-render token")',
        "        _aw(pin, pt_new)",
        "        if run_pin:",
        "            subprocess.run([str(pin)], check=True, timeout=30)",
        "    if cfg.is_file() or cfg.is_symlink():",
        "        cst = os.lstat(cfg)",
        "        if stat.S_ISLNK(cst.st_mode) or not stat.S_ISREG(cst.st_mode):",
        '            raise SystemExit(f"[ERROR] Refusing symlink or non-regular file: {cfg}")',
        '        t = cfg.read_text(encoding="utf-8")',
        '        if re.search(r"(?m)^\\s*drm_device\\s*=", t):',
        '            t = re.sub(r"(?m)^\\s*drm_device\\s*=.*$", f"drm_device = {node}", t)',
        "        else:",
        "            out, ins = [], False",
        "            for ln in t.splitlines():",
        "                out.append(ln)",
        '                if not ins and ln.strip() == "[waydroid]":',
        '                    out.append(f"drm_device = {node}")',
        "                    ins = True",
        "            if not ins:",
        '                out = ["[waydroid]", f"drm_device = {node}"] + out',
        '            t = "\\n".join(out) + "\\n"',
        "        _aw(cfg, t)",
        '    for pn in ("waydroid_base.prop", "waydroid.prop"):',
        "        p = wd / pn",
        "        if not (p.is_file() or p.is_symlink()):",
        "            continue",
        "        pst2 = os.lstat(p)",
        "        if stat.S_ISLNK(pst2.st_mode) or not stat.S_ISREG(pst2.st_mode):",
        '            raise SystemExit(f"[ERROR] Refusing symlink or non-regular file: {p}")',
        '        t = p.read_text(encoding="utf-8")',
        '        if re.search(r"(?m)^\\s*gralloc[.]gbm[.]device\\s*=", t):',
        '            t = re.sub(r"(?m)^\\s*gralloc[.]gbm[.]device\\s*=.*$", f"gralloc.gbm.device={node}", t)',
        "        else:",
        '            t = (t.rstrip("\\n") + "\\n" if t.strip() else "") + f"gralloc.gbm.device={node}\\n"',
        "        if hal:",
        '            if re.search(r"(?m)^\\s*ro[.]hardware[.]vulkan\\s*=", t):',
        '                t = re.sub(r"(?m)^\\s*ro[.]hardware[.]vulkan\\s*=.*$", f"ro.hardware.vulkan={hal}", t)',
        "            else:",
        '                t = (t.rstrip("\\n") + "\\n" if t.strip() else "") + f"ro.hardware.vulkan={hal}\\n"',
        "        _aw(p, t)",
        "    if nodes.is_file() or nodes.is_symlink():",
        "        nst = os.lstat(nodes)",
        "        if stat.S_ISLNK(nst.st_mode) or not stat.S_ISREG(nst.st_mode):",
        '            raise SystemExit(f"[ERROR] Refusing symlink or non-regular file: {nodes}")',
        '        entry = f"lxc.mount.entry = {node} {rel} none bind,create=file,optional 0 0"',
        "        out, done = [], False",
        '        for ln in nodes.read_text(encoding="utf-8").splitlines():',
        '            if re.match(r"^\\s*lxc[.]mount[.]entry\\s*=\\s*/dev/dri/renderD\\d+\\b", ln):',
        "                if not done:",
        "                    out.append(entry)",
        "                    done = True",
        "            else:",
        "                out.append(ln)",
        "        if not done:",
        "            out.append(entry)",
        '        _aw(nodes, "\\n".join(out) + "\\n")',
        "except BaseException:",
        "    for bp, braw, bmode in reversed(backups):",
        "        try:",
        "            _write_bytes(bp, braw, bmode)",
        "        except OSError:",
        "            pass",
        "    raise",
        "if manage_svc:",
        '    subprocess.run(["systemctl", "restart", svc], check=True, timeout=30)',
        "checked, errs = [], []",
        "if pin.is_file():",
        '    if pin_token in pin.read_text(encoding="utf-8"):',
        "        checked.append(pin.name)",
        "    else:",
        '        errs.append(f"{pin} does not contain {pin_token}")',
        "if cfg.is_file():",
        '    m = re.search(r"(?m)^\\s*drm_device\\s*=\\s*(\\S+)", cfg.read_text(encoding="utf-8"))',
        "    if m and m.group(1) == node:",
        '        checked.append("waydroid.cfg")',
        "    else:",
        '        errs.append(f"waydroid.cfg drm_device mismatch: {m.group(1) if m else None}")',
        'for pn in ("waydroid_base.prop", "waydroid.prop"):',
        "    p = wd / pn",
        "    if p.is_file():",
        '        m = re.search(r"(?m)^\\s*gralloc[.]gbm[.]device\\s*=\\s*(\\S+)", p.read_text(encoding="utf-8"))',
        "        if m and m.group(1) == node:",
        "            checked.append(pn)",
        "        else:",
        '            errs.append(f"{pn} gralloc.gbm.device mismatch: {m.group(1) if m else None}")',
        "if nodes.is_file():",
        '    found = re.findall(r"(?m)^\\s*lxc[.]mount[.]entry\\s*=\\s*(/dev/dri/renderD\\d+)\\b", nodes.read_text(encoding="utf-8"))',
        "    if found == [node]:",
        '        checked.append("config_nodes")',
        "    else:",
        '        errs.append(f"config_nodes renderD mismatch: {found}")',
        "if errs:",
        "    for e in errs:",
        '        print("[ERROR]", e)',
        "    raise SystemExit(1)",
        'print(f"[OK] Waydroid GPU -> {node} ({slot} · {name})")',
        'print("[OK] Verified:", ", ".join(checked) if checked else "no config files found")',
        'print("Verify device:   sudo waydroid shell getprop gralloc.gbm.device")',
        'print("Verify renderer: sudo waydroid shell dumpsys SurfaceFlinger | grep -E \\"GLES|Vulkan\\"")',
        'print("Note: Niri composites Waydroid windows on its own render-drm-device; Intel i915 gt_act_freq_mhz may read 0 between frames due to RC6 power-saving (check SurfaceFlinger renderer or card*/gt/gt0/rc6_residency_ms).")',
    ]
    py_script = "\n".join(script_lines)
    # Guarantee identical single-quote parsing in both bash and fish (fish interprets \\ and \' inside '...').
    if "'" in py_script or "\\\\" in py_script:
        raise RuntimeError("Generated Waydroid switch script must not contain single quotes or double backslashes")
    runner = "sudo python3 -c" if use_sudo else "python3 -c"
    return f"waydroid session stop 2>/dev/null; {runner} '{py_script}'"
