#!/usr/bin/env python3
"""Guard Niri's render-drm-device pin across GPU/slot/motherboard changes.

Runs via niri.service ExecStartPre before Niri parses config.kdl.
- Zero writes on normal boots when the managed block already matches.
- Automatically re-pins to the active discrete GPU if PCI topology changes.
- Automatically drops pinning on single-GPU setups so Niri never fails to start.
"""

from __future__ import annotations

import argparse
import os
import re
import sys
import tempfile
from pathlib import Path

BEGIN_MARKER = "// BEGIN SELANDIA-RENDER-GUARD"
END_MARKER = "// END SELANDIA-RENDER-GUARD"
INTEL_IGPU_PCI_SLOT = "0000:00:02.0"


def _read_text(path: Path) -> str:
    try:
        return path.read_text(encoding="utf-8", errors="ignore").strip()
    except OSError:
        return ""


def discover_gpus() -> list[dict[str, object]]:
    by_path_dir = Path("/dev/dri/by-path")
    if not by_path_dir.is_dir():
        return []

    gpus: list[dict[str, object]] = []
    for entry in sorted(by_path_dir.glob("pci-*-render")):
        if not entry.exists():
            continue
        match = re.match(r"^pci-([0-9a-fA-F]{4,8}:[0-9a-fA-F]{2}:[0-9a-fA-F]{2}\.[0-7])-render$", entry.name)
        if not match:
            continue
        pci_slot = match.group(1)
        sys_dev = Path("/sys/bus/pci/devices") / pci_slot
        vendor = _read_text(sys_dev / "vendor").lower()
        device = _read_text(sys_dev / "device").lower()
        pci_class = _read_text(sys_dev / "class").lower()
        if pci_class and not pci_class.startswith("0x03"):
            continue

        connected = False
        drm_dir = sys_dev / "drm"
        if drm_dir.is_dir():
            for status_file in drm_dir.glob("card*/card*-*/status"):
                if _read_text(status_file) == "connected":
                    connected = True
                    break

        is_igpu = (
            (pci_slot == INTEL_IGPU_PCI_SLOT and vendor == "0x8086")
            or (vendor in ("0x8086", "0x1002") and pci_slot.startswith("0000:00:"))
        )
        if not is_igpu and vendor == "0x1002":
            # Detect Ryzen/APU integrated AMD graphics (small UMA carveout <= 2 GiB).
            vram_raw = _read_text(sys_dev / "mem_info_vram_total")
            try:
                if vram_raw and 0 < int(vram_raw) <= 2 * 1024 ** 3:
                    is_igpu = True
            except ValueError:
                pass
        gpus.append(
            {
                "by_path": str(entry),
                "pci_slot": pci_slot,
                "vendor": vendor,
                "device": device,
                "connected": connected,
                "is_discrete": not is_igpu,
            }
        )
    return gpus


def choose_render_device(gpus: list[dict[str, object]]) -> str | None:
    # On single-GPU systems there is no render node drift; let Niri auto-select.
    if len(gpus) <= 1:
        return None

    preferred = os.environ.get("SELANDIA_PREFERRED_RENDER_BY_PATH", "").strip()
    discrete_connected = [g for g in gpus if g["is_discrete"] and g["connected"]]
    if discrete_connected:
        if preferred:
            for g in discrete_connected:
                if g["by_path"] == preferred:
                    return str(g["by_path"])
        return str(discrete_connected[0]["by_path"])

    if preferred:
        for g in gpus:
            if g["by_path"] == preferred:
                return str(g["by_path"])

    connected = [g for g in gpus if g["connected"]]
    if connected:
        return str(connected[0]["by_path"])

    discrete = [g for g in gpus if g["is_discrete"]]
    if discrete:
        return str(discrete[0]["by_path"])

    return None


def build_block(selected: str | None) -> str:
    if selected:
        if not isinstance(selected, str) or any(
            ord(ch) < 0x20 or ord(ch) == 0x7F or ch in ('"', "\\") for ch in selected
        ):
            raise ValueError(f"Invalid render-drm-device path: {selected!r}")
        return (
            f"{BEGIN_MARKER}\n"
            "// 自动守护主渲染节点（由 niri-render-guard 在会话启动前校验）；\n"
            "// 更换显卡、PCIe 插槽或退回单显卡时会自动重选或解除锁定，避免 Niri 黑屏。\n"
            "debug {\n"
            f'    render-drm-device "{selected}"\n'
            "}\n"
            f"{END_MARKER}"
        )
    return (
        f"{BEGIN_MARKER}\n"
        "// 单显卡或未检测到多卡环境：由 Niri 原生自动选择渲染节点。\n"
        f"{END_MARKER}"
    )


def update_local_kdl(config_path: Path, new_block: str, dry_run: bool) -> bool:
    if not config_path.exists():
        if dry_run:
            print(f"[dry-run] {config_path} does not exist; skipping.")
        return False

    real_path = config_path.resolve()
    original = real_path.read_text(encoding="utf-8")

    pattern = re.compile(
        rf"{re.escape(BEGIN_MARKER)}.*?{re.escape(END_MARKER)}",
        flags=re.DOTALL,
    )
    if pattern.search(original):
        updated = pattern.sub(lambda _m: new_block, original, count=1)
    else:
        legacy_pattern = re.compile(
            r"^[ \t]*debug\s*\{\s*render-drm-device\s+\"[^\"]+\"\s*\}",
            flags=re.DOTALL | re.MULTILINE,
        )
        if legacy_pattern.search(original):
            updated = legacy_pattern.sub(lambda _m: new_block, original, count=1)
        else:
            updated = original.rstrip("\n") + "\n\n" + new_block + "\n"

    if updated == original:
        if dry_run:
            print(f"[dry-run] No changes needed in {real_path}.")
        return False

    if dry_run:
        print(f"[dry-run] Would update {real_path} with:\n{new_block}")
        return True

    mode = real_path.stat().st_mode & 0o777
    fd, tmp_name = tempfile.mkstemp(prefix=".local.kdl.", dir=real_path.parent)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as tmp_file:
            os.fchmod(tmp_file.fileno(), mode)
            tmp_file.write(updated)
            tmp_file.flush()
            os.fsync(tmp_file.fileno())
        os.replace(tmp_name, real_path)
        dir_fd = os.open(real_path.parent, os.O_RDONLY | os.O_DIRECTORY)
        try:
            os.fsync(dir_fd)
        finally:
            os.close(dir_fd)
    except BaseException:
        Path(tmp_name).unlink(missing_ok=True)
        raise
    return True


def main() -> int:
    parser = argparse.ArgumentParser(description="Guard Niri render-drm-device config")
    parser.add_argument("--dry-run", action="store_true", help="Print planned action without writing")
    parser.add_argument(
        "--config",
        type=Path,
        default=Path(os.environ.get("XDG_CONFIG_HOME") or (Path.home() / ".config"))
        / "niri"
        / "conf"
        / "local.kdl",
        help="Path to Niri local.kdl",
    )
    args = parser.parse_args()

    try:
        gpus = discover_gpus()
        selected = choose_render_device(gpus)
        if args.dry_run:
            print(f"[dry-run] Discovered GPUs: {gpus}")
            print(f"[dry-run] Selected render-drm-device: {selected!r}")
        block = build_block(selected)
        update_local_kdl(args.config, block, dry_run=args.dry_run)
    except Exception as exc:  # Never block Niri startup on guard error
        print(f"niri-render-guard warning: {exc}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
