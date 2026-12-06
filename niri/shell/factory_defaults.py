#!/usr/bin/env python3
"""Safe Transactional "One-Click Load Default Config" & Recovery Snapshot Engine.

Guarantees:
1. Always creates a timestamped pre-reset snapshot under
   ``~/.local/state/selandia-niri/recovery-snapshots/<id>/`` BEFORE touching
   any file so the user can Undo in 1 click.
2. Preserves machine-specific display layout (``conf/display-settings.kdl``) and
   GPU render guard (``conf/local.kdl``) by default so resetting NEVER causes a
   black screen or broken monitor scaling unless explicitly requested.
3. Validates ``niri/config.kdl`` with ``niri validate`` before committing; if
   validation fails, automatically rolls back to the pre-reset snapshot.
"""
from __future__ import annotations

import datetime
import inspect
import json
import logging
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys

from i18n import tr
import io_utils

_LOG = logging.getLogger(__name__)
_SNAP_ID_RE = re.compile(r"^[0-9]{8}-[0-9]{6}(?:-[0-9]+)?$")
_STORED_NAME_RE = re.compile(r"^[A-Za-z0-9_]+\.bak$")
_SLOWDOWN_RE = re.compile(r"^\s*slowdown\s+[0-9.]+", re.MULTILINE)
_ZOOM_RE = re.compile(r"^\s*zoom\s+[0-9.]+", re.MULTILINE)
_CORNER_RADIUS_RE = re.compile(r"(\bgeometry-corner-radius\s+)\d+")
_SCREENSHOT_PATH_RE = re.compile(r"^\s*screenshot-path\b.*$", re.MULTILINE)

BASE = Path(__file__).resolve().parent.parent
MAX_SNAPSHOTS = 15

MODULES = ("appearance", "desktop", "performance", "frontend", "power")

# Default values for modular KDL settings that live tweaks can edit.
DEFAULT_ANIMATIONS_SLOWDOWN = 1.0
DEFAULT_OVERVIEW_ZOOM = 0.50
DEFAULT_CORNER_RADIUS = 12
DEFAULT_SCREENSHOT_PATH = "~/Pictures/Screenshots/Screenshot from %Y-%m-%d %H-%M-%S.png"
DEFAULT_SWAYNC_TIMEOUT = 6


def _state_dir() -> Path:
    return io_utils.xdg_state_home() / "selandia-niri"


def _xdg_config() -> Path:
    return io_utils.xdg_config_home()


def snapshots_dir() -> Path:
    return _state_dir() / "recovery-snapshots"


def _defaults_lock():
    return io_utils.reentrant_file_lock(_state_dir() / "factory-defaults.lock")


def _atomic_write(path: Path, text: str, *, mode: int | None = None) -> None:
    io_utils.atomic_write_text(path, text, mode=mode, default_mode=0o644, fsync_dir=True, reject_symlink=True)


def _tracked_files(base: Path, *, include_displays: bool = False) -> list[tuple[str, Path]]:
    st = _state_dir()
    cfg = _xdg_config()
    items: list[tuple[str, Path]] = [
        ("niri_startup", base / "conf/01-startup.kdl"),
        ("niri_animations", base / "conf/animations.kdl"),
        ("niri_windows", base / "conf/windows.kdl"),
        ("niri_desktop_settings", base / "conf/desktop-settings.kdl"),
        ("swaync_config", base / "swaync/config.json"),
        ("state_appearance", st / "appearance.json"),
        ("state_desktop", st / "desktop-settings.json"),
        ("state_performance", st / "performance.json"),
        ("state_omni", st / "omni_frontend_state.json"),
        ("state_power", st / "power.json"),
        ("state_audio_overamp", st / "audio_overamp.json"),
        ("swayidle_managed", base / "swayidle/managed.conf"),
        ("proxy_env", cfg / "environment.d/95-selandia-proxy.conf"),
        ("pipewire_audio", cfg / "pipewire/pipewire.conf.d/90-selandia-audio.conf"),
        ("pipewire_pulse_audio", cfg / "pipewire/pipewire-pulse.conf.d/90-selandia-pulse.conf"),
    ]
    if include_displays:
        items.append(("niri_display_settings", base / "conf/display-settings.kdl"))
        items.append(("state_display_settings", st / "display/settings.json"))
    return items


def create_snapshot(*, base: Path | None = None, reason: str = "before-defaults",
                    include_displays: bool = False) -> dict:
    """Capture a complete rollback snapshot of all user desktop settings & KDL files."""
    root = BASE if base is None else Path(base)
    with _defaults_lock():
        snap_root = snapshots_dir()
        if snap_root.is_symlink():
            raise OSError(f"Refusing symlinked snapshots directory: {snap_root}")
        snap_root.mkdir(mode=0o700, parents=True, exist_ok=True)
        try:
            os.chmod(snap_root, 0o700)
        except OSError:
            pass
        ts = datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
        suffix = 0
        while True:
            snap_id = ts if suffix == 0 else f"{ts}-{suffix}"
            target = snap_root / snap_id
            try:
                target.mkdir(mode=0o700, exist_ok=False)
                break
            except FileExistsError:
                suffix += 1
        files_dir = target / "files"
        files_dir.mkdir(mode=0o700, exist_ok=False)

        entries: list[dict] = []
        for key, src in _tracked_files(root, include_displays=include_displays):
            exists = not src.is_symlink() and src.is_file()
            stored_name = f"{key}.bak"
            orig_mode = None
            if exists:
                orig_mode = stat.S_IMODE(src.lstat().st_mode)
                io_utils.atomic_write_bytes(
                    files_dir / stored_name,
                    src.read_bytes(),
                    mode=0o600,
                    fsync_dir=False,
                )
            entries.append({
                "key": key,
                "path": str(src),
                "existed": exists,
                "stored": stored_name if exists else "",
                "mode": orig_mode,
            })

        manifest = {
            "id": snap_id,
            "created_at": datetime.datetime.now().isoformat(timespec="seconds"),
            "reason": reason,
            "include_displays": include_displays,
            "entries": entries,
        }
        _atomic_write(target / "manifest.json", json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", mode=0o600)
        _prune_old_snapshots(snap_root)
        return manifest


def _prune_old_snapshots(snap_root: Path) -> None:
    dirs = sorted(
        (p for p in snap_root.iterdir()
         if not p.is_symlink() and p.is_dir() and _SNAP_ID_RE.fullmatch(p.name) and (p / "manifest.json").is_file()),
        key=lambda p: p.name,
    )
    for old in dirs[:-MAX_SNAPSHOTS]:
        shutil.rmtree(old, ignore_errors=True)


def list_snapshots() -> list[dict]:
    """List saved recovery snapshots newest-first (ID strictly bound to folder name)."""
    snap_root = snapshots_dir()
    if snap_root.is_symlink() or not snap_root.is_dir():
        return []
    out: list[dict] = []
    for folder in sorted((p for p in snap_root.iterdir() if not p.is_symlink() and p.is_dir()),
                         key=lambda p: p.name, reverse=True):
        if not _SNAP_ID_RE.fullmatch(folder.name):
            continue
        mf = folder / "manifest.json"
        if mf.is_symlink() or not mf.is_file():
            continue
        try:
            data = json.loads(mf.read_text(encoding="utf-8"))
            if isinstance(data, dict) and isinstance(data.get("entries"), list):
                # Never trust manifest-internal id to traverse outside folder.
                data["id"] = folder.name
                out.append(data)
        except (OSError, ValueError):
            continue
    return out


def _validate_kdl(base: Path) -> tuple[bool, str]:
    cfg = base / "config.kdl"
    if not shutil.which("niri") or not cfg.is_file():
        return True, ""
    res = subprocess.run(["niri", "validate", "-c", str(cfg)], capture_output=True, text=True, timeout=8)
    if res.returncode == 0:
        return True, ""
    return False, (res.stderr or res.stdout).strip()[-240:]


def _reset_live_pipewire_metadata() -> None:
    """Clear forced PipeWire clock overrides back to dynamic defaults (0)."""
    if os.environ.get("SELANDIA_SKIP_LIVE_RELOAD") == "1" or not shutil.which("pw-metadata"):
        return
    for key in ("clock.force-rate", "clock.force-quantum"):
        subprocess.run(
            ["pw-metadata", "-n", "settings", "0", key, "0"],
            capture_output=True, text=True, timeout=3, check=False,
        )


def _reload_live_desktop(base: Path) -> list[str]:
    warnings: list[str] = []
    if os.environ.get("SELANDIA_SKIP_LIVE_RELOAD") == "1":
        return warnings
    if os.environ.get("NIRI_SOCKET") and shutil.which("niri"):
        try:
            subprocess.run(["niri", "msg", "action", "load-config-file"],
                           capture_output=True, text=True, timeout=5, check=False)
        except (OSError, subprocess.SubprocessError) as err:
            warnings.append(f"niri reload: {err}")
    if shutil.which("swaync-client"):
        try:
            subprocess.run(["swaync-client", "--skip-wait", "-R"], capture_output=True, text=True, timeout=3, check=False)
        except (OSError, subprocess.SubprocessError) as err:
            warnings.append(f"swaync reload: {err}")
    try:
        import reload_components
        reload_components.reload_components(full=False, base=base)
    except (OSError, RuntimeError, subprocess.SubprocessError) as err:
        _LOG.debug("reload_components warning during defaults reload: %s", err)
        warnings.append(f"components reload: {err}")
    pw_conf = _xdg_config() / "pipewire/pipewire.conf.d/90-selandia-audio.conf"
    if not pw_conf.is_file():
        try:
            _reset_live_pipewire_metadata()
        except (OSError, subprocess.SubprocessError) as err:
            warnings.append(f"pipewire reset: {err}")
    try:
        import config_files_backend as cfg_be
        cfg_be.reload_config("desk.pipewire", base=base)
        cfg_be.reload_config("desk.proxy", base=base)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as err:
        _LOG.debug("config reload warning during defaults reload: %s", err)
        warnings.append(f"config reload: {err}")
    try:
        import island
        import performance_backend
        island.send("reload-prefs")
        island.send("perf", **performance_backend.bar_payload())
    except (OSError, ValueError, RuntimeError) as err:
        _LOG.debug("island reload notify warning: %s", err)
        warnings.append(f"island notify: {err}")
    return warnings


def restore_snapshot(snapshot_id: str | None = None, *, base: Path | None = None, reload_live: bool = True) -> dict:
    """Restore files from a previously saved recovery snapshot (default: latest)."""
    root = BASE if base is None else Path(base)
    if snapshot_id is not None and not _SNAP_ID_RE.fullmatch(str(snapshot_id)):
        raise ValueError(tr(f"Invalid snapshot id: {snapshot_id}", f"无效的恢复快照编号：{snapshot_id}"))
    allowed_targets = dict(_tracked_files(root, include_displays=True))
    # Retain legacy snapshot key for pre-fix backups that recorded displays.json.
    allowed_targets["state_displays"] = _state_dir() / "displays.json"
    warnings: list[str] = []
    with _defaults_lock():
        snaps = list_snapshots()
        if not snaps:
            raise RuntimeError(tr("No recovery snapshot available to restore", "没有可还原的恢复快照"))
        chosen = snaps[0] if not snapshot_id else next((s for s in snaps if s["id"] == snapshot_id), None)
        if chosen is None:
            raise ValueError(tr(f"Snapshot not found: {snapshot_id}", f"未找到恢复快照：{snapshot_id}"))

        files_dir = snapshots_dir() / chosen["id"] / "files"
        if files_dir.is_symlink() or not files_dir.is_dir():
            raise OSError(tr("Snapshot files directory is missing or untrusted", "恢复快照文件目录缺失或不可信"))
        files_dir_real = files_dir.resolve()
        restored = 0
        for entry in chosen.get("entries", []):
            if not isinstance(entry, dict):
                raise ValueError(tr("Malformed snapshot manifest entry", "恢复快照清单条目格式无效"))
            key = entry.get("key")
            if not isinstance(key, str) or key not in allowed_targets:
                raise ValueError(tr(f"Untrusted snapshot target key: {key!r}", f"恢复快照包含不受信任的目标键：{key!r}"))
            # Bind destination strictly to allow-listed tracked path; never trust raw entry["path"].
            dst = allowed_targets[key]
            io_utils.ensure_regular_or_absent(dst, label="restore target")
            if entry.get("existed") and entry.get("stored"):
                stored = entry["stored"]
                if not isinstance(stored, str) or not _STORED_NAME_RE.fullmatch(stored):
                    raise ValueError(tr(f"Untrusted snapshot stored filename: {stored!r}", f"恢复快照包含非法备份文件名：{stored!r}"))
                src = files_dir / stored
                if src.is_symlink() or not src.resolve().is_relative_to(files_dir_real):
                    raise OSError(tr("Snapshot source escapes snapshot directory", "快照源文件越界"))
                if src.is_file():
                    raw_mode = entry.get("mode")
                    target_mode = (raw_mode & 0o666) if type(raw_mode) is int and 0 < raw_mode <= 0o777 else (
                        0o600 if key in ("proxy_env",) or key.startswith("state_") else 0o644
                    )
                    io_utils.atomic_write_bytes(dst, src.read_bytes(), mode=target_mode, fsync_dir=True, reject_symlink=True)
                    restored += 1
            else:
                if not dst.is_symlink():
                    dst.unlink(missing_ok=True)

        # Clear in-memory caches so newly restored JSON is read immediately.
        try:
            import frontend_state
            frontend_state.clear_cache()
        except (ImportError, OSError) as err:
            warnings.append(f"cache clear: {err}")

    if reload_live:
        warnings.extend(_reload_live_desktop(root))

    return {
        "ok": True,
        "snapshot_id": chosen["id"],
        "restored_files": restored,
        "warnings": warnings,
        "message": tr(f"Restored recovery snapshot {chosen['id']} ({restored} files)",
                      f"已还原恢复快照 {chosen['id']}（共 {restored} 份配置）"),
    }


def _reset_kdl_defaults(base: Path) -> None:
    # 1. animations.kdl -> slowdown 1.0, overview zoom 0.50
    anim = base / "conf/animations.kdl"
    if anim.is_file():
        text = anim.read_text(encoding="utf-8")
        if _SLOWDOWN_RE.search(text):
            text = _SLOWDOWN_RE.sub(f"    slowdown {DEFAULT_ANIMATIONS_SLOWDOWN}", text, count=1)
        if _ZOOM_RE.search(text):
            text = _ZOOM_RE.sub(f"    zoom {DEFAULT_OVERVIEW_ZOOM}", text, count=1)
        _atomic_write(anim, text)

    # 2. windows.kdl -> geometry-corner-radius 12
    win = base / "conf/windows.kdl"
    if win.is_file():
        text = win.read_text(encoding="utf-8")
        text = _CORNER_RADIUS_RE.sub(rf"\g<1>{DEFAULT_CORNER_RADIUS}", text, count=1)
        _atomic_write(win, text)

    # 3. 01-startup.kdl -> default screenshot-path
    st_kdl = base / "conf/01-startup.kdl"
    if st_kdl.is_file():
        text = st_kdl.read_text(encoding="utf-8")
        line = f'screenshot-path "{DEFAULT_SCREENSHOT_PATH}"'
        if _SCREENSHOT_PATH_RE.search(text):
            text = _SCREENSHOT_PATH_RE.sub(line, text, count=1)
        _atomic_write(st_kdl, text)


def _reset_frontend_defaults(root: Path, warnings: list[str]) -> None:
    import capability_registry
    import frontend_state
    frontend_state.clear_cache()
    for key, default_val in capability_registry.DEFAULTS.items():
        frontend_state.set_value(key, default_val)
    # Clear user session proxy/PipeWire/over-amplification overrides & reset SwayNC toast timeout
    (_xdg_config() / "environment.d/95-selandia-proxy.conf").unlink(missing_ok=True)
    (_xdg_config() / "pipewire/pipewire.conf.d/90-selandia-audio.conf").unlink(missing_ok=True)
    (_xdg_config() / "pipewire/pipewire-pulse.conf.d/90-selandia-pulse.conf").unlink(missing_ok=True)
    (_state_dir() / "audio_overamp.json").unlink(missing_ok=True)
    swaync_cfg = root / "swaync/config.json"
    if swaync_cfg.is_file():
        try:
            data = json.loads(swaync_cfg.read_text(encoding="utf-8"))
            if isinstance(data, dict):
                data["timeout"] = DEFAULT_SWAYNC_TIMEOUT
                data["timeout-low"] = max(2, DEFAULT_SWAYNC_TIMEOUT - 2)
                _atomic_write(swaync_cfg, json.dumps(data, ensure_ascii=False, indent=2) + "\n")
            else:
                warnings.append("swaync/config.json: expected JSON object")
        except (OSError, ValueError) as err:
            warnings.append(f"swaync/config.json: {err}")


def _reset_performance_defaults() -> None:
    import performance_backend
    performance_backend.set_auto_policy(
        auto_dynamic=True,
        work_mode="balanced",
        app_rules=[],
        gaming_vrr=True,
        gaming_low_latency_audio=True,
        gaming_auto_dnd=True,
        gaming_mute_wallpaper=True,
        gaming_pause_wallpaper=False,
        apply_subsystems=False,
    )
    performance_backend.set_mode(
        "balanced",
        source="manual",
        reason=tr("Default config restored", "已恢复默认配置"),
        apply_subsystems=False,
    )


def _reset_desktop_module_defaults(root: Path) -> None:
    _reset_kdl_defaults(root)
    desk_kdl = root / "conf/desktop-settings.kdl"
    import desktop_settings
    accepts_base = "base" in inspect.signature(desktop_settings.restore_defaults).parameters
    try:
        if accepts_base:
            desktop_settings.restore_defaults("desktop", base=root)
            desktop_settings.restore_defaults("input", base=root)
        elif root.resolve() == BASE.resolve():
            desktop_settings.restore_defaults("desktop")
            desktop_settings.restore_defaults("input")
        else:
            raise RuntimeError("desktop_settings.restore_defaults lacks base parameter for isolated reset")
    except RuntimeError:
        # One-Click Defaults already backed up the user's file in the snapshot above,
        # so hand-edited or broken desktop-settings.kdl is safely reset to clean defaults.
        _atomic_write(desk_kdl, "// Managed by Selandia Control Center — default layout & input settings.\n")


def _reset_display_defaults(root: Path) -> None:
    import display_backend
    disp_kdl = root / "conf/display-settings.kdl"
    if disp_kdl.is_file():
        _atomic_write(disp_kdl, display_backend.render_settings({}))
    disp_dir = _state_dir() / "display"
    for name in ("settings.json", "pending.json"):
        target = disp_dir / name
        if not target.is_symlink():
            target.unlink(missing_ok=True)


def load_defaults(*, modules: tuple[str, ...] | list[str] | None = None,
                  include_displays: bool = False, base: Path | None = None,
                  reload_live: bool = True) -> dict:
    """Safely reset selected (or all) modules to verified defaults with auto-backup."""
    root = BASE if base is None else Path(base)
    selected = tuple(MODULES) if not modules else tuple(m for m in modules if m in MODULES)
    if not selected:
        raise ValueError(tr("No valid modules selected for default restore", "未选择有效的默认配置模块"))

    warnings: list[str] = []
    applied: list[str] = []
    with _defaults_lock():
        snap = create_snapshot(base=root, reason="one-click-defaults:" + ",".join(selected),
                               include_displays=include_displays)
        rolled_back = False
        try:
            if "frontend" in selected:
                _reset_frontend_defaults(root, warnings)
                applied.append("frontend")

            if "performance" in selected:
                _reset_performance_defaults()
                applied.append("performance")

            if "desktop" in selected:
                _reset_desktop_module_defaults(root)
                applied.append("desktop")

            appearance_res = None
            if "appearance" in selected:
                import appearance
                appearance_res = appearance.restore_defaults(base=root)
                applied.append("appearance")

            if "power" in selected:
                import system_settings
                try:
                    system_settings.save_power(
                        dict(system_settings.DEFAULT_POWER),
                        base=root,
                        reload=reload_live,
                    )
                    applied.append("power")
                except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as err:
                    _LOG.warning("power defaults reset failed: %s", err)
                    warnings.append(f"power: {err}")

            if include_displays:
                _reset_display_defaults(root)
                applied.append("displays")

            ok_kdl, kdl_err = _validate_kdl(root)
            if not ok_kdl:
                rollback_note = ""
                try:
                    restore_snapshot(snap["id"], base=root, reload_live=False)
                    rolled_back = True
                except Exception as rb_err:
                    rolled_back = True
                    rollback_note = f" (rollback error: {rb_err})"
                raise RuntimeError(tr("Validation failed after reset; rolled back automatically: ",
                                      "载入默认配置后校验失败，已自动回滚原配置：") + kdl_err + rollback_note)
        except BaseException as exc:
            if not rolled_back:
                try:
                    restore_snapshot(snap["id"], base=root, reload_live=False)
                except Exception as rb_err:
                    raise RuntimeError(f"{exc} (rollback also failed: {rb_err})") from exc
            raise

    # Apply live desktop side effects only AFTER KDL validation passes so rollbacks stay clean.
    if "appearance" in applied and appearance_res is not None and root.resolve() == BASE.resolve():
        try:
            import application_theme
            application_theme.apply_mode(appearance_res)
        except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as err:
            _LOG.debug("application_theme sync warning: %s", err)
            warnings.append(f"application_theme: {err}")
    if "performance" in applied and reload_live:
        try:
            import performance_backend
            performance_backend.set_mode("balanced", source="manual",
                                         reason=tr("Default config restored", "已恢复默认配置"),
                                         apply_subsystems=True)
        except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as err:
            warnings.append(f"performance live apply: {err}")
    if reload_live:
        warnings.extend(_reload_live_desktop(root))

    return {
        "ok": True,
        "snapshot_id": snap["id"],
        "modules": applied,
        "warnings": warnings,
        "preserved_displays": not include_displays,
        "message": tr(
            f"Factory defaults loaded ({', '.join(applied)}). Pre-reset backup saved as {snap['id']}.",
            f"已安全载入默认配置（{', '.join(applied)}），原配置已自动备份为快照 {snap['id']}。",
        ),
    }


def main(argv: list[str] | None = None) -> int:
    args = sys.argv[1:] if argv is None else argv
    if not args or args[0] == "list":
        print(json.dumps(list_snapshots(), ensure_ascii=False, indent=2))
        return 0
    if args[0] == "restore":
        mods = None
        inc_disp = "--include-displays" in args
        if "--module" in args:
            idx = args.index("--module")
            if idx + 1 < len(args):
                mods = [m.strip() for m in args[idx + 1].split(",") if m.strip()]
        res = load_defaults(modules=mods, include_displays=inc_disp)
        print(json.dumps(res, ensure_ascii=False, indent=2))
        return 0
    if args[0] == "undo":
        snap_id = args[1] if len(args) > 1 else None
        res = restore_snapshot(snap_id)
        print(json.dumps(res, ensure_ascii=False, indent=2))
        return 0
    print("Usage: factory_defaults.py {restore [--module a,b] [--include-displays] | list | undo [snapshot_id]}",
          file=sys.stderr)
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
