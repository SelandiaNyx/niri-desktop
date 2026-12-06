#!/usr/bin/env python3
"""Real System Tweaks & Native Niri/PipeWire/NM/BlueZ/SwayNC/DDC Backends.

Every Control Center setting calls a real executor here (user-space config/IPC
or strictly allow-listed Polkit helper) — zero unwired no-op stubs.
"""
from __future__ import annotations

import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

from i18n import tr

BASE = Path(__file__).resolve().parent.parent


def _xdg_config() -> Path:
    return Path(os.environ.get("XDG_CONFIG_HOME", str(Path.home() / ".config")))


def _atomic_write(path: Path, text: str, *, mode: int | None = None) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    if mode is None:
        try:
            mode = path.stat().st_mode & 0o777
        except OSError:
            mode = 0o644
    fd, tmp = tempfile.mkstemp(prefix=f".{path.name}.", dir=path.parent)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as fh:
            os.fchmod(fh.fileno(), mode)
            fh.write(text)
            fh.flush()
            os.fsync(fh.fileno())
        os.replace(tmp, path)
    except BaseException:
        Path(tmp).unlink(missing_ok=True)
        raise


def _validate_and_reload_niri(target_path: Path, new_text: str, *, base: Path | None = None) -> tuple[bool, str]:
    """Stage-validate a Niri KDL tree BEFORE writing to the live file, then reload."""
    root = Path(base or BASE).resolve()
    if shutil.which("niri") and (root / "config.kdl").is_file():
        try:
            rel = target_path.resolve().relative_to(root)
        except ValueError:
            return False, tr("Refusing to write Niri config outside base directory", "拒绝写入基准目录之外的 Niri 配置")
        with tempfile.TemporaryDirectory(prefix="selandia-niri-stage-") as tmp:
            stage = Path(tmp) / "niri"
            for src in root.rglob("*.kdl"):
                if src.is_symlink():
                    try:
                        if not src.resolve().is_relative_to(root):
                            continue
                    except OSError:
                        continue
                if src.is_file():
                    dest = stage / src.relative_to(root)
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copy2(src, dest)
            staged_target = stage / rel
            staged_target.parent.mkdir(parents=True, exist_ok=True)
            if staged_target.is_symlink():
                staged_target.unlink()
            staged_target.write_text(new_text, encoding="utf-8")
            try:
                res = subprocess.run(
                    ["niri", "validate", "-c", str(stage / "config.kdl")],
                    capture_output=True, text=True, timeout=8,
                )
            except (OSError, subprocess.SubprocessError) as err:
                return False, tr("Niri validation failed: ", "Niri 校验执行失败：") + str(err)
            if res.returncode != 0:
                detail = (res.stderr or res.stdout).strip()[-240:]
                return False, tr("Niri validation rejected change: ", "Niri 配置校验未通过，未写入磁盘：") + detail
    _atomic_write(target_path, new_text)
    if base is None and shutil.which("niri") and os.environ.get("NIRI_SOCKET"):
        try:
            reload_res = subprocess.run(
                ["niri", "msg", "action", "load-config-file"],
                capture_output=True, text=True, timeout=5, check=False,
            )
        except (OSError, subprocess.SubprocessError) as err:
            return False, tr("Saved config, but live Niri reload failed: ", "配置已保存，但 Niri 热重载失败：") + str(err)
        if reload_res.returncode != 0:
            detail = (reload_res.stderr or reload_res.stdout).strip()[-180:]
            return False, tr("Saved config, but live Niri reload failed: ", "配置已保存，但 Niri 热重载失败：") + detail
    return True, tr("Niri configuration validated and reloaded", "Niri 配置已校验并实时重载")


# ---------------------------------------------------------------------------
# 1. Native Niri Capture: Color Picker (replaces hyprpicker), OCR, Screenshot Dir, Clipboard
# ---------------------------------------------------------------------------
def color_pick(fmt: str | None = None) -> tuple[bool, str]:
    """Pick a pixel natively via ``niri msg --json pick-color`` and copy to clipboard."""
    if not shutil.which("niri"):
        return False, tr("niri binary not found", "未找到 niri")
    if fmt is None:
        try:
            import frontend_state
            fmt = str(frontend_state.get("capture.picker_format", "hex"))
        except Exception:
            fmt = "hex"
    try:
        res = subprocess.run(["niri", "msg", "--json", "pick-color"],
                             capture_output=True, text=True, timeout=60)
        if res.returncode != 0:
            return False, (res.stderr or res.stdout).strip() or tr("Color pick cancelled", "已取消取色")
        data = json.loads(res.stdout)
        rgb = data.get("rgb") or data.get("PickedColor", {}).get("rgb")
        if not isinstance(rgb, list) or len(rgb) < 3:
            return False, tr("No color picked", "未读取到颜色值")
        r, g, b = (max(0, min(255, round(float(c) * 255))) for c in rgb[:3])
        if fmt == "rgb":
            out = f"rgb({r}, {g}, {b})"
        elif fmt == "hsl":
            rf, gf, bf = r / 255.0, g / 255.0, b / 255.0
            mx, mn = max(rf, gf, bf), min(rf, gf, bf)
            l = (mx + mn) / 2.0
            if mx == mn:
                h = s = 0.0
            else:
                d = mx - mn
                s = d / (2.0 - mx - mn) if l > 0.5 else d / (mx + mn)
                if mx == rf:
                    h = ((gf - bf) / d + (6 if gf < bf else 0)) / 6.0
                elif mx == gf:
                    h = ((bf - rf) / d + 2) / 6.0
                else:
                    h = ((rf - gf) / d + 4) / 6.0
            out = f"hsl({round(h * 360)}, {round(s * 100)}%, {round(l * 100)}%)"
        else:
            out = f"#{r:02X}{g:02X}{b:02X}"
        if shutil.which("wl-copy"):
            subprocess.run(["wl-copy"], input=out, text=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=3, check=False)
        if shutil.which("notify-send"):
            subprocess.run(["notify-send", "-a", "Selandia Color Picker", "--",
                            tr("Color Copied", "已复制取色"), out], timeout=3, check=False)
        return True, out
    except (OSError, ValueError, subprocess.SubprocessError) as err:
        return False, str(err)


def ocr_clipboard(lang: str | None = None) -> tuple[bool, str]:
    """Extract text from the current clipboard image via local offline Tesseract OCR."""
    if not shutil.which("tesseract"):
        return False, tr("tesseract is not installed", "未安装 tesseract")
    if not shutil.which("wl-paste"):
        return False, tr("wl-clipboard is not installed", "未安装 wl-clipboard")
    if lang is None:
        try:
            import frontend_state
            lang = str(frontend_state.get("capture.ocr_lang", "chi_sim+eng"))
        except Exception:
            lang = "chi_sim+eng"
    # Verify installed tesseract language packs and gracefully fall back to eng if chi_sim missing.
    try:
        avail = subprocess.run(["tesseract", "--list-langs"], capture_output=True, text=True, timeout=4)
        langs = {ln.strip() for ln in avail.stdout.splitlines()[1:] if ln.strip()}
        requested = [p for p in lang.split("+") if p in langs]
        effective_lang = "+".join(requested) if requested else ("eng" if "eng" in langs else "")
        if not effective_lang:
            return False, tr("No tesseract language packs found", "未检测到可用的 Tesseract 语言包")
        img = subprocess.run(["wl-paste", "--type", "image/png"], capture_output=True, timeout=4)
        if img.returncode != 0 or not img.stdout:
            return False, tr("Copy a screenshot to the clipboard first (Print / Mod+Shift+S)",
                             "请先截图到剪贴板（Print 或 Mod+Shift+S），再运行屏幕识字")
        res = subprocess.run(
            ["tesseract", "stdin", "stdout", "-l", effective_lang],
            input=img.stdout, capture_output=True, timeout=20,
        )
        text = res.stdout.decode("utf-8", errors="replace").strip()
        if not text:
            return False, tr("No text recognized in clipboard image", "剪贴板图片中未识别到文字")
        if shutil.which("wl-copy"):
            subprocess.run(["wl-copy"], input=text, text=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=3, check=False)
        if shutil.which("notify-send"):
            preview = text.replace("\n", " ")[:120]
            subprocess.run(["notify-send", "-a", "Selandia OCR", "--",
                            tr(f"OCR copied ({effective_lang})", f"已识字并复制（{effective_lang}）"),
                            preview], timeout=3, check=False)
        return True, tr(f"Recognized {len(text)} chars ({effective_lang})", f"已识别 {len(text)} 字（{effective_lang}）")
    except (OSError, subprocess.SubprocessError) as err:
        return False, str(err)


def set_screenshot_dir(directory: str) -> tuple[bool, str]:
    """Update ``screenshot-path`` in ``niri/conf/01-startup.kdl`` safely."""
    if not isinstance(directory, str):
        return False, tr("Invalid screenshot directory path", "无效的截图保存路径")
    cleaned = directory.strip().rstrip("/")
    if (
        not cleaned
        or any(ch in cleaned for ch in ('"', "\\", ";", "\x00", "\n", "\r"))
        or any(ord(ch) < 0x20 or ord(ch) == 0x7F for ch in cleaned)
    ):
        return False, tr("Invalid screenshot directory path", "无效的截图保存路径")
    target = BASE / "conf/01-startup.kdl"
    if not target.is_file():
        return False, tr("conf/01-startup.kdl not found", "未找到 conf/01-startup.kdl")
    line = f'screenshot-path "{cleaned}/Screenshot from %Y-%m-%d %H-%M-%S.png"'
    text = target.read_text(encoding="utf-8")
    if re.search(r"^\s*screenshot-path\b.*$", text, re.MULTILINE):
        updated = re.sub(r"^\s*screenshot-path\b.*$", lambda _m: line, text, count=1, flags=re.MULTILINE)
    else:
        updated = text.rstrip() + "\n" + line + "\n"
    return _validate_and_reload_niri(target, updated)


def set_clip_store_images(enabled: bool) -> tuple[bool, str]:
    """Toggle ``selandia-niri@clipboard-image.service`` persistently via mask/unmask + start/stop."""
    if not shutil.which("systemctl"):
        return False, tr("systemctl unavailable", "systemctl 不可用")
    unit = "selandia-niri@clipboard-image.service"
    if enabled:
        subprocess.run(["systemctl", "--user", "unmask", unit], capture_output=True, text=True, timeout=6, check=False)
        res = subprocess.run(["systemctl", "--user", "start", unit], capture_output=True, text=True, timeout=6)
    else:
        res = subprocess.run(["systemctl", "--user", "mask", "--now", unit], capture_output=True, text=True, timeout=6)
    if res.returncode != 0:
        return False, (res.stderr or res.stdout).strip()[:180] or tr("Service update failed", "服务切换失败")
    return True, tr("Image clipboard watcher active" if enabled else "Image clipboard watcher paused",
                    "已开启图片剪贴板记录" if enabled else "已暂停图片剪贴板记录")


# ---------------------------------------------------------------------------
# 2. PipeWire Audio & EasyEffects DSP
# ---------------------------------------------------------------------------
_PIPEWIRE_ALLOWED_RATES = ("44100", "48000", "88200", "96000", "176400", "192000")
_PIPEWIRE_ALLOWED_QUANTUMS = ("64", "128", "256", "512", "1024")


def _pipewire_quantum_bounds(rate_int: int, quant_int: int) -> tuple[int, int]:
    """Scale min/max quantum safely with sample rate per ``pipewire.conf(5)``."""
    scale = max(1, round(rate_int / 48000))
    min_q = min(quant_int, 64 * scale)
    max_q = max(quant_int, 2048 * scale)
    return min_q, max_q


def easyeffects_unit_path() -> Path:
    return _xdg_config() / "systemd/user/easyeffects.service"


def apply_pipewire_settings(samplerate: str | None = None, quantum: str | None = None) -> tuple[bool, str]:
    """Apply live PipeWire clock rate & quantum cleanly and persist drop-in confs.

    - Expands ``default.clock.allowed-rates`` to 44.1/48/88.2/96/176.4/192 kHz.
    - Scales ``min-quantum`` / ``max-quantum`` proportionally for 96/192 kHz.
    - Writes ``pipewire-pulse.conf.d/90-selandia-pulse.conf`` when quantum < 256
      and removes it when quantum >= 256.
    - Only invokes ``pw-metadata`` for explicitly changed parameter(s), keeping
      ``clock.force-rate 0`` for default 48 kHz dynamic rate switching, and verifies
      return codes.
    """
    import frontend_state
    import live_probe

    conf_path = _xdg_config() / "pipewire/pipewire.conf.d/90-selandia-audio.conf"
    existing_conf = (
        live_probe.parse_pipewire_conf(conf_path.read_text(encoding="utf-8", errors="replace"))
        if conf_path.is_file() else {}
    )
    existing_rate = existing_conf.get("default.clock.rate", (None, None))[0]
    existing_quant = existing_conf.get("default.clock.quantum", (None, None))[0]

    apply_rate = samplerate is not None
    apply_quant = quantum is not None
    if not apply_rate and not apply_quant:
        apply_rate = True
        apply_quant = True

    rate = str(samplerate if samplerate is not None else (existing_rate or frontend_state.get("sound.pw_samplerate", "48000")))
    quant = str(quantum if quantum is not None else (existing_quant or frontend_state.get("sound.pw_quantum", "1024")))
    if rate not in _PIPEWIRE_ALLOWED_RATES:
        return False, tr("Unsupported sample rate", "不支持的采样率")
    if quant not in _PIPEWIRE_ALLOWED_QUANTUMS:
        return False, tr("Unsupported quantum buffer", "不支持的缓冲量子")

    rate_int = int(rate)
    quant_int = int(quant)
    min_quant, max_quant = _pipewire_quantum_bounds(rate_int, quant_int)
    allowed_rates_str = " ".join(_PIPEWIRE_ALLOWED_RATES)

    conf_text = (
        "# Managed by Selandia Control Center\n"
        "context.properties = {\n"
        f"    default.clock.rate          = {rate}\n"
        f"    default.clock.allowed-rates = [ {allowed_rates_str} ]\n"
        f"    default.clock.quantum       = {quant}\n"
        f"    default.clock.min-quantum   = {min_quant}\n"
        f"    default.clock.max-quantum   = {max_quant}\n"
        "}\n"
    )
    _atomic_write(conf_path, conf_text)

    pulse_conf_path = _xdg_config() / "pipewire/pipewire-pulse.conf.d/90-selandia-pulse.conf"
    if quant_int < 256:
        pulse_text = (
            "# Managed by Selandia Control Center\n"
            "pulse.properties = {\n"
            f"    pulse.min.req     = {quant}/{rate}\n"
            f"    pulse.min.quantum = {quant}/{rate}\n"
            "}\n"
        )
        _atomic_write(pulse_conf_path, pulse_text)
    else:
        pulse_conf_path.unlink(missing_ok=True)

    if shutil.which("pw-metadata"):
        meta_cmds: list[list[str]] = []
        if apply_rate:
            # Keep clock.force-rate at 0 for default 48 kHz so allowed-rates dynamic switching works.
            force_rate = "0" if rate == "48000" else rate
            meta_cmds.append(["pw-metadata", "-n", "settings", "0", "clock.force-rate", force_rate])
        if apply_quant:
            meta_cmds.append(["pw-metadata", "-n", "settings", "0", "clock.force-quantum", quant])
        for cmd in meta_cmds:
            try:
                res = subprocess.run(cmd, capture_output=True, text=True, timeout=3, check=False)
            except (OSError, subprocess.SubprocessError) as err:
                return False, tr(
                    "Saved PipeWire config, but live pw-metadata update failed: ",
                    "PipeWire 配置已保存，但实时 pw-metadata 更新失败：",
                ) + str(err)
            if res.returncode != 0:
                detail = (res.stderr or res.stdout).strip()[:160] or f"exit {res.returncode}"
                return False, tr(
                    "Saved PipeWire config, but live pw-metadata update failed: ",
                    "PipeWire 配置已保存，但实时 pw-metadata 更新失败：",
                ) + detail
    return True, f"{rate_int / 1000:g} kHz · {quant} samples"


def persist_pipewire_runtime(*, force: bool = False) -> tuple[bool, str]:
    """Read live PipeWire runtime clock metadata and persist it to 90-selandia-audio.conf.

    Refuses by default to permanently bake transient gaming/performance mode
    low-latency quantum overrides unless ``force=True``.
    """
    if not force:
        try:
            import performance_backend
            perf_st = performance_backend.read_state()
            if (
                perf_st.get("mode") in ("gaming", "performance")
                and bool(perf_st.get("gaming_low_latency_audio", True))
            ):
                return False, tr(
                    "Temporary gaming/performance low-latency quantum override is active; switch back to Balanced mode before persisting PipeWire defaults.",
                    "当前处于游戏或高性能临时低延迟量子覆盖状态，请切回平衡模式后再持久化 PipeWire 默认参数。",
                )
        except Exception:
            pass

    import live_probe
    probed = live_probe.probe_live_values(("sound.pw_samplerate", "sound.pw_quantum"), mirror=True)
    rate = str(probed["sound.pw_samplerate"].value or "48000")
    quant = str(probed["sound.pw_quantum"].value or "1024")
    if rate not in _PIPEWIRE_ALLOWED_RATES:
        rate = "48000"
    if quant not in _PIPEWIRE_ALLOWED_QUANTUMS:
        quant = "1024"
    return apply_pipewire_settings(samplerate=rate, quantum=quant)


def set_easyeffects_enabled(enabled: bool) -> tuple[bool, str]:
    """Enable/disable persistent EasyEffects ``--service-mode`` user systemd service."""
    import time

    uid_str = str(os.getuid())
    ee_bin = "/usr/bin/easyeffects" if os.access("/usr/bin/easyeffects", os.X_OK) else shutil.which("easyeffects")
    if enabled:
        if not ee_bin or any(ch in ee_bin for ch in ("\n", "\r", "\x00")):
            return False, tr("easyeffects is not installed", "未安装 easyeffects")
        quoted_ee = '"' + ee_bin.replace("\\", "\\\\").replace('"', '\\"').replace("%", "%%") + '"'
        unit_path = easyeffects_unit_path()
        unit_text = (
            "# Managed by Selandia Control Center\n"
            "[Unit]\n"
            "Description=EasyEffects Audio DSP Service\n"
            "PartOf=graphical-session.target\n"
            "After=pipewire.service pipewire-pulse.service wireplumber.service graphical-session.target\n"
            "Wants=pipewire.service pipewire-pulse.service\n"
            "\n"
            "[Service]\n"
            "Type=simple\n"
            f"ExecStart={quoted_ee} --service-mode\n"
            f"ExecStop={quoted_ee} -q\n"
            "Restart=on-failure\n"
            "RestartSec=2\n"
            "\n"
            "[Install]\n"
            "WantedBy=graphical-session.target\n"
        )
        if not unit_path.is_file() or unit_path.read_text(encoding="utf-8", errors="replace") != unit_text:
            _atomic_write(unit_path, unit_text)
        if shutil.which("systemctl"):
            subprocess.run(["systemctl", "--user", "daemon-reload"], capture_output=True, text=True, timeout=6, check=False)
            res = subprocess.run(
                ["systemctl", "--user", "enable", "--now", "easyeffects.service"],
                capture_output=True, text=True, timeout=8, check=False,
            )
            if res.returncode != 0:
                detail = (res.stderr or res.stdout).strip()[:180]
                return False, detail or tr("Failed to enable easyeffects.service", "启用 easyeffects.service 失败")
        else:
            subprocess.Popen(
                [ee_bin, "--service-mode"],
                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL, start_new_session=True,
            )
            deadline = time.monotonic() + 2.0
            while time.monotonic() < deadline:
                if shutil.which("pgrep") and subprocess.run(
                    ["pgrep", "-u", uid_str, "-x", "easyeffects"], capture_output=True, timeout=1
                ).returncode == 0:
                    break
                time.sleep(0.1)
        return True, tr("EasyEffects DSP service enabled and started", "EasyEffects 后台音频服务已启用并启动")

    if shutil.which("systemctl"):
        subprocess.run(
            ["systemctl", "--user", "disable", "--now", "easyeffects.service"],
            capture_output=True, text=True, timeout=8, check=False,
        )
    if ee_bin:
        subprocess.run([ee_bin, "-q"], capture_output=True, text=True, timeout=4, check=False)
    # Wait gracefully for EasyEffects to flush presets & exit before falling back to user-scoped pkill.
    still_running = False
    if shutil.which("pgrep"):
        deadline = time.monotonic() + 2.0
        while True:
            still_running = subprocess.run(
                ["pgrep", "-u", uid_str, "-x", "easyeffects"], capture_output=True, timeout=1
            ).returncode == 0
            if not still_running or time.monotonic() >= deadline:
                break
            time.sleep(0.1)
    if still_running and shutil.which("pkill"):
        subprocess.run(["pkill", "-u", uid_str, "-x", "easyeffects"], capture_output=True, text=True, timeout=3, check=False)
        deadline = time.monotonic() + 1.0
        while time.monotonic() < deadline:
            if not shutil.which("pgrep") or subprocess.run(
                ["pgrep", "-u", uid_str, "-x", "easyeffects"], capture_output=True, timeout=1
            ).returncode != 0:
                break
            time.sleep(0.1)
    return True, tr("EasyEffects DSP service stopped and disabled", "EasyEffects 后台音频服务已停止并禁用")


# ---------------------------------------------------------------------------
# 3. Monitor DDC/CI Contrast (verified on DP-6 /dev/i2c-29 VCP 0x12)
# ---------------------------------------------------------------------------
def set_ddc_contrast(value: int) -> tuple[bool, str]:
    """Set hardware monitor contrast via ``ddcutil setvcp 12 <value>``."""
    if not shutil.which("ddcutil"):
        return False, tr("ddcutil is not installed", "未安装 ddcutil")
    val = max(0, min(100, int(value)))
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

    raw_val = val
    try:
        import live_probe
        max_vcp = live_probe.ddc_contrast_maximum(bus)
        if max_vcp and max_vcp != 100:
            raw_val = max(0, min(max_vcp, round(val * max_vcp / 100)))
    except Exception:
        pass

    cmd = ["ddcutil", "--noconfig", "--terse"]
    if bus is not None:
        cmd.extend(["--bus", str(bus)])
    cmd.extend(["setvcp", "12", str(raw_val)])
    try:
        if lock_cm is not None:
            with lock_cm:
                res = subprocess.run(cmd, capture_output=True, text=True, timeout=8)
        else:
            res = subprocess.run(cmd, capture_output=True, text=True, timeout=8)
        if res.returncode == 0:
            try:
                import live_probe
                live_probe.invalidate_ddc_cache()
            except Exception:
                pass
            return True, tr(f"Monitor contrast set to {val}%", f"显示器硬件对比度已设为 {val}%")
        return False, (res.stderr or res.stdout).strip()[:160] or tr("DDC contrast failed", "DDC 对比度设置失败")
    except (OSError, RuntimeError, subprocess.SubprocessError) as err:
        return False, str(err)


# ---------------------------------------------------------------------------
# 4. Niri Animations, Overview Zoom & Window Corner Radius
# ---------------------------------------------------------------------------
def set_compositor_tweaks(*, anim_speed: float | None = None, overview_zoom: int | None = None) -> tuple[bool, str]:
    """Update ``niri/conf/animations.kdl`` slowdown and overview zoom cleanly."""
    target = BASE / "conf/animations.kdl"
    if not target.is_file():
        return False, tr("conf/animations.kdl not found", "未找到 conf/animations.kdl")
    text = target.read_text(encoding="utf-8")
    if anim_speed is not None:
        speed = max(0.5, min(2.0, float(anim_speed)))
        slowdown = round(1.0 / speed, 2)
        if re.search(r"^\s*slowdown\s+[0-9.]+", text, re.MULTILINE):
            text = re.sub(r"^\s*slowdown\s+[0-9.]+", f"    slowdown {slowdown}", text, count=1, flags=re.MULTILINE)
        else:
            text = re.sub(r"(animations\s*\{)", f"\\1\n    slowdown {slowdown}", text, count=1)
    if overview_zoom is not None:
        zoom = round(max(0.35, min(0.80, int(overview_zoom) / 100.0)), 2)
        if re.search(r"^\s*zoom\s+[0-9.]+", text, re.MULTILINE):
            text = re.sub(r"^\s*zoom\s+[0-9.]+", f"    zoom {zoom}", text, count=1, flags=re.MULTILINE)
    return _validate_and_reload_niri(target, text)


def set_window_corner_radius(radius: int) -> tuple[bool, str]:
    """Update global ``geometry-corner-radius`` in ``niri/conf/windows.kdl``."""
    target = BASE / "conf/windows.kdl"
    if not target.is_file():
        return False, tr("conf/windows.kdl not found", "未找到 conf/windows.kdl")
    r = max(0, min(32, int(radius)))
    text = target.read_text(encoding="utf-8")
    updated, count = re.subn(
        r"(\bgeometry-corner-radius\s+)\d+",
        rf"\g<1>{r}",
        text,
        count=1,
    )
    if count == 0:
        return False, tr("geometry-corner-radius rule not found", "未找到圆角规则")
    return _validate_and_reload_niri(target, updated)


def notify_bar_prefs_changed() -> tuple[bool, str]:
    """Notify live Eww / Island bridge to reload bar/island preferences immediately."""
    try:
        import island
        island.send("reload-prefs")
    except Exception:
        pass
    return True, tr("Top Bar & Island updated live", "顶栏与灵动岛已实时刷新")


# ---------------------------------------------------------------------------
# 5. NetworkManager Link Policy & Session Proxy Environment
# ---------------------------------------------------------------------------
def _active_nm_connection_info() -> tuple[str | None, str | None]:
    if not shutil.which("nmcli"):
        return None, None
    try:
        res = subprocess.run(["nmcli", "-t", "-f", "UUID,TYPE,DEVICE", "connection", "show", "--active"],
                             capture_output=True, text=True, timeout=4)
        for line in res.stdout.splitlines():
            parts = line.split(":")
            if len(parts) >= 2 and parts[1] in ("802-3-ethernet", "802-11-wireless", "ethernet", "wifi"):
                dev = parts[2] if len(parts) >= 3 and parts[2] else None
                return parts[0], dev
    except (OSError, subprocess.SubprocessError):
        pass
    return None, None


def _active_nm_connection() -> str | None:
    return _active_nm_connection_info()[0]


def apply_nm_policy(*, metered: bool | None = None, dns_preset: str | None = None,
                    ipv6_mode: str | None = None) -> tuple[bool, str]:
    """Modify active NetworkManager connection (metered / DNS preset / IPv6) with zero-drop reapply first."""
    if not shutil.which("nmcli"):
        return False, tr("NetworkManager (nmcli) is unavailable", "NetworkManager 不可用")
    uuid, device = _active_nm_connection_info()
    if not uuid:
        return False, tr("No active Ethernet/Wi-Fi connection", "当前没有活动的网络接口")
    args = ["nmcli", "connection", "modify", uuid]
    v4_only_args = ["nmcli", "connection", "modify", uuid]
    if metered is not None:
        args.extend(["connection.metered", "yes" if metered else "no"])
        v4_only_args.extend(["connection.metered", "yes" if metered else "no"])
    if dns_preset is not None:
        presets = {
            "auto": ("", "no", "", "no"),
            "cloudflare": (
                "1.1.1.1 1.0.0.1", "yes",
                "2606:4700:4700::1111 2606:4700:4700::1001", "yes",
            ),
            "alidns": (
                "223.5.5.5 223.6.6.6", "yes",
                "2400:3200::1 2400:3200:baba::1", "yes",
            ),
            "quad9": (
                "9.9.9.9 149.112.112.112", "yes",
                "2620:fe::fe 2620:fe::9", "yes",
            ),
        }
        dns4, ignore4, dns6, ignore6 = presets.get(dns_preset, ("", "no", "", "no"))
        v4_only_args.extend(["ipv4.dns", dns4, "ipv4.ignore-auto-dns", ignore4])
        args.extend(["ipv4.dns", dns4, "ipv4.ignore-auto-dns", ignore4])
        if ipv6_mode != "disabled":
            args.extend(["ipv6.dns", dns6, "ipv6.ignore-auto-dns", ignore6])
    if ipv6_mode is not None:
        method = "disabled" if ipv6_mode == "disabled" else "auto"
        args.extend(["ipv6.method", method])
        v4_only_args.extend(["ipv6.method", method])
    try:
        res = subprocess.run(args, capture_output=True, text=True, timeout=6)
        if res.returncode != 0 and dns_preset is not None and args != v4_only_args:
            err_txt = (res.stderr or res.stdout).lower()
            if "ipv6" in err_txt:
                res = subprocess.run(v4_only_args, capture_output=True, text=True, timeout=6)
        if res.returncode != 0:
            return False, (res.stderr or res.stdout).strip()[:180] or tr("nmcli update failed", "网络策略更新失败")
        reapplied = False
        if device:
            reapply_res = subprocess.run(["nmcli", "device", "reapply", device],
                                         capture_output=True, text=True, timeout=6, check=False)
            reapplied = reapply_res.returncode == 0
        if not reapplied:
            up_res = subprocess.run(["nmcli", "connection", "up", uuid], capture_output=True, text=True, timeout=8, check=False)
            if up_res.returncode != 0:
                detail = (up_res.stderr or up_res.stdout).strip()[:180] or tr("Failed to reactivate connection", "重新激活连接失败")
                return False, detail
        return True, tr("Active connection policy applied live", "已实时应用至当前活动网络连接")
    except (OSError, subprocess.SubprocessError) as err:
        return False, str(err)


def apply_proxy_settings() -> tuple[bool, str]:
    """Write ``~/.config/environment.d/95-selandia-proxy.conf`` & sync systemd + D-Bus env."""
    import frontend_state
    mode = str(frontend_state.get("net.proxy_mode", "direct"))
    http_addr = str(frontend_state.get("net.proxy_http", "127.0.0.1:7897")).strip()
    socks_addr = str(frontend_state.get("net.proxy_socks", "127.0.0.1:7897")).strip()
    bypass = str(frontend_state.get("net.proxy_bypass", "localhost,127.0.0.1,192.168.0.0/16,10.0.0.0/8")).strip()

    proxy_keys = ("http_proxy", "https_proxy", "HTTP_PROXY", "HTTPS_PROXY", "all_proxy", "ALL_PROXY", "no_proxy", "NO_PROXY")
    conf_path = _xdg_config() / "environment.d/95-selandia-proxy.conf"
    if mode == "direct" or not http_addr:
        conf_path.unlink(missing_ok=True)
        if shutil.which("systemctl"):
            subprocess.run(
                ["systemctl", "--user", "daemon-reload"],
                capture_output=True, text=True, timeout=4, check=False,
            )
            subprocess.run(
                ["systemctl", "--user", "unset-environment", *proxy_keys],
                capture_output=True, text=True, timeout=4, check=False,
            )
        if shutil.which("dbus-update-activation-environment"):
            subprocess.run(
                ["dbus-update-activation-environment", *[f"{k}=" for k in proxy_keys]],
                capture_output=True, text=True, timeout=4, check=False,
            )
        return True, tr("System proxy disabled (Direct)", "已关闭系统代理（全部直连）")

    for field in (http_addr, socks_addr, bypass):
        if (
            any(ch in field for ch in ("\n", "\r", "\0", "\\", "$", '"', "'", "`"))
            or any(ord(ch) < 0x20 or ord(ch) == 0x7F or ch.isspace() for ch in field)
        ):
            return False, tr("Proxy fields contain disallowed whitespace, quotes, or control characters",
                             "代理地址与白名单不允许包含空白、引号、变量展开符或控制字符")

    import io_utils
    from urllib.parse import urlsplit
    http_url = http_addr if "://" in http_addr else f"http://{http_addr}"
    parsed_http = urlsplit(http_url)
    if parsed_http.scheme not in ("http", "https", "socks5", "socks5h") or not parsed_http.hostname:
        return False, tr("Invalid HTTP proxy URL", "HTTP 代理地址格式无效")
    pairs: dict[str, str] = {
        "http_proxy": http_url,
        "https_proxy": http_url,
        "HTTP_PROXY": http_url,
        "HTTPS_PROXY": http_url,
    }
    unset_keys: list[str] = []
    if socks_addr:
        socks_url = socks_addr if "://" in socks_addr else f"socks5h://{socks_addr}"
        parsed_socks = urlsplit(socks_url)
        if parsed_socks.scheme not in ("socks5", "socks5h", "socks4", "socks4a", "http", "https") or not parsed_socks.hostname:
            return False, tr("Invalid SOCKS proxy URL", "SOCKS 代理地址格式无效")
        pairs["all_proxy"] = socks_url
        pairs["ALL_PROXY"] = socks_url
    else:
        unset_keys.extend(["all_proxy", "ALL_PROXY"])
    if bypass:
        pairs["no_proxy"] = bypass
        pairs["NO_PROXY"] = bypass
    else:
        unset_keys.extend(["no_proxy", "NO_PROXY"])
    assignments = [f"{k}={v}" for k, v in pairs.items()]
    lines = ["# Managed by Selandia Control Center"] + assignments
    io_utils.atomic_write_text(conf_path, "\n".join(lines) + "\n", mode=0o600, fsync_dir=True)
    if shutil.which("systemctl"):
        if unset_keys:
            subprocess.run(
                ["systemctl", "--user", "unset-environment", *unset_keys],
                capture_output=True, text=True, timeout=4, check=False,
            )
        subprocess.run(
            ["systemctl", "--user", "set-environment", *assignments],
            capture_output=True, text=True, timeout=4, check=False,
        )
    if shutil.which("dbus-update-activation-environment"):
        dbus_args = assignments + [f"{k}=" for k in unset_keys]
        subprocess.run(
            ["dbus-update-activation-environment", *dbus_args],
            capture_output=True, text=True, timeout=4, check=False,
        )
    display_host = parsed_http.hostname + (f":{parsed_http.port}" if parsed_http.port else "")
    safe_http_display = f"{parsed_http.scheme}://{display_host}"
    return True, tr(f"Session proxy active ({safe_http_display})", f"系统代理已生效（{safe_http_display}）")


# ---------------------------------------------------------------------------
# 6. Bluetooth Discoverable Timeout (BlueZ D-Bus)
# ---------------------------------------------------------------------------
def set_bt_discoverable_timeout(seconds: int) -> tuple[bool, str]:
    sec = max(0, min(600, int(seconds)))
    try:
        from gi.repository import Gio, GLib
        import bluetooth_backend
        st = bluetooth_backend.read_state()
        adapter = st.get("adapter")
        if not adapter or not adapter.get("path"):
            return False, tr("No Bluetooth adapter found", "未检测到蓝牙适配器")
        bus = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
        bus.call_sync(
            "org.bluez", adapter["path"], "org.freedesktop.DBus.Properties", "Set",
            GLib.Variant("(ssv)", ("org.bluez.Adapter1", "DiscoverableTimeout", GLib.Variant("u", sec))),
            None, Gio.DBusCallFlags.NONE, 3000, None,
        )
        return True, tr(
            f"Adapter discoverable timeout: {sec}s (runtime only; edit /etc/bluetooth/main.conf to persist)",
            f"蓝牙可被发现超时已设为 {sec} 秒（仅本次运行生效，持久化请编辑 /etc/bluetooth/main.conf）",
        )
    except Exception as err:
        return False, str(err)


# ---------------------------------------------------------------------------
# 7. SwayNC Focus Modes & Toast Timeout
# ---------------------------------------------------------------------------
def apply_focus_mode(mode: str) -> tuple[bool, str]:
    if not shutil.which("swaync-client"):
        return False, tr("swaync-client not found", "未安装 SwayNC")
    flag = "-df" if mode == "off" else "-dn"
    try:
        res = subprocess.run(["swaync-client", "--skip-wait", flag], capture_output=True, text=True, timeout=3)
        if res.returncode != 0:
            return False, (res.stderr or res.stdout).strip()[:160] or tr("Failed to set DND", "设置勿扰模式失败")
        return True, tr("All notifications enabled" if mode == "off" else f"Focus mode active ({mode})",
                        "已恢复全部通知" if mode == "off" else f"已开启专注勿扰模式（{mode}）")
    except (OSError, subprocess.SubprocessError) as err:
        return False, str(err)


def set_swaync_timeout(seconds: int) -> tuple[bool, str]:
    sec = max(2, min(15, int(seconds)))
    cfg_path = BASE / "swaync/config.json"
    if not cfg_path.is_file():
        return False, tr("swaync/config.json not found", "未找到 swaync/config.json")
    try:
        data = json.loads(cfg_path.read_text(encoding="utf-8"))
        if not isinstance(data, dict):
            return False, tr("swaync/config.json is malformed", "swaync/config.json 格式无效")
        data["timeout"] = sec
        data["timeout-low"] = max(2, sec - 2)
        _atomic_write(cfg_path, json.dumps(data, ensure_ascii=False, indent=2) + "\n")
        try:
            import ui_assets
            ui_assets.write(base=BASE)
        except Exception:
            pass
        if shutil.which("swaync-client"):
            subprocess.run(["swaync-client", "--skip-wait", "-R"], capture_output=True, text=True, timeout=3, check=False)
        return True, tr(f"Notification auto-dismiss: {sec}s", f"通知自动消失时长已设为 {sec} 秒")
    except (OSError, ValueError) as err:
        return False, str(err)


# ---------------------------------------------------------------------------
# 8. Icon Theme, Cursor Theme & Lockscreen Options
# ---------------------------------------------------------------------------
def _validate_theme_token(value: str, label: str) -> str:
    if not isinstance(value, str):
        raise ValueError(f"Invalid {label}")
    cleaned = value.strip()
    if (
        not cleaned
        or len(cleaned) > 128
        or any(ch in cleaned for ch in ("\r", "\n", "\x00", "\\", '"', "[", "]", "$", "`"))
        or any(ord(ch) < 0x20 or ord(ch) == 0x7F for ch in cleaned)
    ):
        raise ValueError(f"Invalid {label}: contains disallowed characters")
    return cleaned


def _set_ini_section_key(path: Path, section: str, key: str, value: str) -> None:
    """Update or insert ``key=value`` inside ``[section]`` preserving all other lines."""
    for part in (section, key, value):
        if any(ch in part for ch in ("\r", "\n", "\x00")) or any(ord(ch) < 0x20 or ord(ch) == 0x7F for ch in part):
            raise ValueError("INI field contains disallowed control characters")
    if "[$" in key or "[$" in section:
        raise ValueError("INI key/section contains disallowed KConfig expansion")
    text = path.read_text(encoding="utf-8", errors="replace") if path.is_file() else ""
    lines = text.splitlines(keepends=True)
    active = ""
    seen_section = False
    inserted = False
    out: list[str] = []
    for line in lines:
        m = re.fullmatch(r"\s*\[(.+)\]\s*", line)
        if m:
            if active == section and not inserted:
                out.append(f"{key}={value}\n")
                inserted = True
            active = m.group(1)
            if active == section:
                seen_section = True
            out.append(line)
            continue
        if active == section and "=" in line and not line.lstrip().startswith(("#", ";")):
            if line.split("=", 1)[0].strip() == key:
                if not inserted:
                    out.append(f"{key}={value}\n")
                    inserted = True
                continue
        out.append(line)
    if not inserted:
        if out and not out[-1].endswith("\n"):
            out.append("\n")
        if not seen_section:
            out.append(f"[{section}]\n")
        out.append(f"{key}={value}\n")
    _atomic_write(path, "".join(out))


def set_icon_or_cursor_theme(*, icon_theme: str | None = None, cursor_theme: str | None = None) -> tuple[bool, str]:
    """Sync icon or cursor theme across gsettings, GTK ini, qt6ct, kdeglobals, and Niri ``cursor { xcursor-theme }``."""
    try:
        if icon_theme is not None and icon_theme != "":
            icon_theme = _validate_theme_token(icon_theme, "icon theme")
        if cursor_theme is not None and cursor_theme != "":
            cursor_theme = _validate_theme_token(cursor_theme, "cursor theme")
    except ValueError as err:
        return False, str(err)
    if shutil.which("gsettings"):
        if icon_theme:
            subprocess.run(["gsettings", "set", "org.gnome.desktop.interface", "icon-theme", "--", icon_theme],
                           capture_output=True, text=True, timeout=3, check=False)
        if cursor_theme:
            subprocess.run(["gsettings", "set", "org.gnome.desktop.interface", "cursor-theme", "--", cursor_theme],
                           capture_output=True, text=True, timeout=3, check=False)
    for ver in ("gtk-3.0", "gtk-4.0"):
        ini = _xdg_config() / ver / "settings.ini"
        for key, val in (("gtk-icon-theme-name", icon_theme), ("gtk-cursor-theme-name", cursor_theme)):
            if val:
                _set_ini_section_key(ini, "Settings", key, val)
    if icon_theme:
        qt6ct_cfg = _xdg_config() / "qt6ct/qt6ct.conf"
        if qt6ct_cfg.is_file():
            _set_ini_section_key(qt6ct_cfg, "Appearance", "icon_theme", icon_theme)
        kde_cfg = _xdg_config() / "kdeglobals"
        if kde_cfg.is_file():
            _set_ini_section_key(kde_cfg, "Icons", "Theme", icon_theme)
    if cursor_theme:
        default_cursor_ini = Path.home() / ".icons/default/index.theme"
        _set_ini_section_key(default_cursor_ini, "Icon Theme", "Inherits", cursor_theme)
        try:
            import config_structured
            import kdl_resolver
            res = kdl_resolver.effective(("cursor", "xcursor-theme"), base=BASE)
            target = Path(res.path) if (res.path and Path(res.path).is_file() and res.rel_path != "conf/desktop-settings.kdl") else (BASE / "conf/input.kdl")
            if target.is_file():
                updated = config_structured.input_set_cursor_theme(target.read_text(encoding="utf-8"), cursor_theme)
                ok_kdl, msg_kdl = _validate_and_reload_niri(target, updated)
                if not ok_kdl:
                    return False, msg_kdl
        except Exception as err:
            return False, str(err)
    return True, tr("GTK, Niri & desktop theme synced", "图标与光标主题已同步至 GTK 与 Niri 会话")


def set_gaming_vrr_rule(enabled: bool, *, base: Path | None = None) -> tuple[bool, str]:
    """Update rule #1 ``variable-refresh-rate`` in ``conf/window-rules-games.kdl``."""
    target = Path(base or BASE) / "conf/window-rules-games.kdl"
    if not target.is_file():
        return True, tr("Gaming rules file absent", "未找到游戏窗口规则文件")
    import config_structured
    try:
        updated = config_structured.games_rules_set_vrr(target.read_text(encoding="utf-8"), 0, bool(enabled))
        return _validate_and_reload_niri(target, updated, base=base)
    except Exception as err:
        return False, str(err)


def sync_swaylock_options() -> tuple[bool, str]:
    """Re-render swaylock.conf using updated lockscreen preferences."""
    try:
        import appearance
        settings = appearance.load_settings()
        appearance.apply_settings(settings)
        return True, tr("Lockscreen configuration updated", "锁屏配置已实时更新")
    except Exception as err:
        return False, str(err)


# ---------------------------------------------------------------------------
# 9. Privacy Mic Kill Switch & User / System Service Toggles
# ---------------------------------------------------------------------------
def set_mic_muted(muted: bool) -> tuple[bool, str]:
    if not shutil.which("wpctl"):
        return False, tr("wireplumber (wpctl) not found", "未安装 wireplumber")
    res = subprocess.run(["wpctl", "set-mute", "@DEFAULT_AUDIO_SOURCE@", "1" if muted else "0"],
                         capture_output=True, text=True, timeout=3)
    if res.returncode != 0:
        return False, (res.stderr or res.stdout).strip()[:160] or tr("Failed to toggle mic", "切换麦克风失败")
    return True, tr("Microphone blocked" if muted else "Microphone active",
                    "麦克风已全局静音" if muted else "麦克风已恢复收音")


def set_user_service(unit: str, enabled: bool) -> tuple[bool, str]:
    import polkit_helper
    if not isinstance(unit, str) or not polkit_helper._UNIT_RE.fullmatch(unit):
        return False, tr("Invalid systemd unit name", "无效的 systemd 单元名称")
    if not shutil.which("systemctl"):
        return False, tr("systemctl unavailable", "systemctl 不可用")
    action = "enable" if enabled else "disable"
    res = subprocess.run(["systemctl", "--user", action, "--now", "--", unit],
                         capture_output=True, text=True, timeout=8)
    if res.returncode != 0:
        return False, (res.stderr or res.stdout).strip()[:180] or tr("User service failed", "用户服务操作失败")
    return True, f"{unit}: {'enabled' if enabled else 'disabled'}"


def set_system_service(unit: str, enabled: bool) -> tuple[bool, str]:
    import polkit_helper
    try:
        polkit_helper.systemctl_system("enable" if enabled else "disable", unit, now=True)
        return True, f"{unit}: {'active' if enabled else 'stopped'}"
    except Exception as err:
        return False, str(err)


_SWAPPINESS_PERSIST = True


def set_swappiness_persist(enabled: bool) -> None:
    global _SWAPPINESS_PERSIST
    _SWAPPINESS_PERSIST = bool(enabled)


def get_swappiness_persist() -> bool:
    return _SWAPPINESS_PERSIST


def render_sysctl_assignment(orig_text: str, key: str, value: int) -> str:
    """Replace ``key = ...`` in a sysctl drop-in or append if absent."""
    pat = re.compile(rf"^\s*-?{re.escape(key)}\s*=.*$", re.MULTILINE)
    new_line = f"{key} = {int(value)}"
    if pat.search(orig_text):
        updated = pat.sub(lambda _m: new_line, orig_text, count=1)
        return updated.rstrip("\n") + "\n"
    base_txt = orig_text.rstrip("\n")
    sep = "\n" if base_txt else ""
    return f"{base_txt}{sep}{new_line}\n"


def set_swappiness(value: int, *, persist: bool | None = None) -> tuple[bool, str]:
    """Apply ``vm.swappiness`` live and persist to the winning sysctl.d file (write-through)."""
    import config_files_backend as cfg_be
    import live_probe
    import polkit_helper

    if isinstance(value, bool):
        return False, tr("Sysctl value must be an integer", "内核参数值必须为整数")
    try:
        val = int(value)
    except (ValueError, TypeError):
        return False, tr("Sysctl value must be an integer", "内核参数值必须为整数")
    low, high = polkit_helper._ALLOWED_SYSCTL_INT["vm.swappiness"]
    if not (low <= val <= high):
        return False, tr(f"Value out of safe range ({low}..{high})", f"参数超出安全范围（{low}..{high}）")
    do_persist = _SWAPPINESS_PERSIST if persist is None else bool(persist)
    try:
        polkit_helper.set_sysctl("vm.swappiness", val)
        if do_persist:
            _cur_disk, win_path, _line = live_probe.sysctl_effective("vm.swappiness")
            target_path = win_path if (win_path and os.path.normpath(win_path) in polkit_helper._ALLOWED_SYSTEM_CONFIGS) else (
                "/etc/sysctl.d/99-selandia-zram.conf" if Path("/sys/block/zram0").is_dir() else "/etc/sysctl.d/99-selandia-tuning.conf"
            )
            spec_id = live_probe.sysctl_config_id_for_path(target_path) or "sys.sysctl_zram"
            existing = Path(target_path).read_text(encoding="utf-8", errors="replace") if Path(target_path).is_file() else ""
            updated = render_sysctl_assignment(existing, "vm.swappiness", val)
            cfg_be.save_config(spec_id, updated, auto_reload=False)
            return True, tr(f"vm.swappiness={val} (live & persisted)", f"vm.swappiness={val}（实时生效并已持久化）")
        return True, tr(f"vm.swappiness={val} (runtime only)", f"vm.swappiness={val}（仅本次运行生效）")
    except Exception as err:
        return False, str(err)


def _wait_scx_convergence(
    target: str,
    *,
    installed: set[str],
    timeout: float = 6.0,
    interval: float = 0.1,
    sysfs_root: Path | None = None,
) -> tuple[bool, str]:
    """Wait for ``scx.service`` (Type=simple) to finish BPF load/unload in ``/sys/kernel/sched_ext``."""
    import time
    import live_probe

    root = Path("/sys/kernel/sched_ext") if sysfs_root is None else Path(sysfs_root)
    state_path = root / "state"
    ops_path = root / "root/ops"
    if not state_path.is_file():
        return True, ""

    started = time.monotonic()
    deadline = started + max(0.0, float(timeout))
    state = ""
    ops = ""
    while True:
        try:
            state = state_path.read_text(encoding="utf-8").strip()
        except OSError:
            state = ""
        try:
            ops = ops_path.read_text(encoding="utf-8").strip()
        except OSError:
            ops = ""

        if target == "disabled":
            if state != "enabled":
                return True, "disabled"
        else:
            if state == "enabled" and live_probe.parse_scx_ops(ops, installed) == target:
                return True, ops
            if time.monotonic() - started >= 0.4 and shutil.which("systemctl"):
                try:
                    st_res = subprocess.run(
                        ["systemctl", "is-active", "scx.service"],
                        capture_output=True, text=True, timeout=2,
                    )
                    if st_res.stdout.strip() == "failed":
                        return False, tr(
                            f"scx.service failed to start {target}; inspect journalctl -u scx.service",
                            f"scx.service 启动 {target} 失败，请检查 journalctl -u scx.service",
                        )
                except (OSError, subprocess.SubprocessError):
                    pass

        remaining = deadline - time.monotonic()
        if remaining <= 0:
            break
        time.sleep(min(interval, remaining))

    if target == "disabled":
        return False, tr("Timed out waiting for sched_ext to unload", "等待 sched_ext 卸载超时")
    return False, tr(
        f"Timed out waiting for {target} to load (current: {state or 'disabled'} / {ops or 'none'})",
        f"等待 {target} 加载超时（当前状态：{state or 'disabled'} / {ops or '无'}）",
    )


def set_scx_scheduler(scheduler: str, *, wait_timeout: float = 6.0) -> tuple[bool, str]:
    """Write ``SCX_SCHEDULER=<name>`` into ``/etc/default/scx`` and enable/restart ``scx.service``."""
    import config_files_backend as cfg_be
    import config_structured
    import live_probe
    import polkit_helper

    if scheduler == "disabled":
        try:
            polkit_helper.systemctl_system("disable", "scx.service", now=True)
            if wait_timeout > 0:
                ok_wait, detail = _wait_scx_convergence("disabled", installed=set(), timeout=wait_timeout)
                if not ok_wait:
                    return False, detail
            return True, tr("Restored default Linux EEVDF scheduler", "已恢复内核默认 EEVDF 调度器")
        except Exception as err:
            return False, str(err)

    installed = set(live_probe.installed_scx_names())
    if not isinstance(scheduler, str) or not re.fullmatch(r"scx_[a-z0-9_]+", scheduler):
        return False, tr("Unsupported sched_ext scheduler", "不支持的 sched_ext 调度器")
    if scheduler not in installed:
        return False, tr(f"{scheduler} not installed (install scx-scheds first)", f"未安装 {scheduler}（请先安装 scx-scheds）")
    usr_bin_sched = Path("/usr/bin") / scheduler
    if not (usr_bin_sched.is_file() and os.access(usr_bin_sched, os.X_OK)):
        return False, tr(f"{scheduler} not installed (install scx-scheds first)", f"未安装 {scheduler}（请先安装 scx-scheds）")

    # Prevent conflict with scx_loader.service (Linux sched_ext allows only one active BPF scheduler).
    if shutil.which("systemctl"):
        try:
            r_la = subprocess.run(["systemctl", "is-active", "scx_loader.service"], capture_output=True, text=True, timeout=2)
            r_le = subprocess.run(["systemctl", "is-enabled", "scx_loader.service"], capture_output=True, text=True, timeout=2)
            if r_la.stdout.strip() == "active" or r_le.stdout.strip() in ("enabled", "enabled-runtime"):
                return False, tr(
                    "scx_loader.service is active/enabled and conflicts with scx.service; disable scx_loader.service first",
                    "检测到 scx_loader.service 已启用或运行，与 scx.service 互斥，请先禁用 scx_loader.service",
                )
        except (OSError, subprocess.SubprocessError):
            pass

    try:
        scx_path = Path("/etc/default/scx")
        orig = scx_path.read_text(encoding="utf-8", errors="replace") if scx_path.is_file() else ""
        rendered = config_structured.scx_render(scheduler, orig_text=orig)
        if rendered != orig:
            cfg_be.save_config("sys.scx", rendered, auto_reload=False)

        is_enabled = False
        is_active = False
        if shutil.which("systemctl"):
            r_en = subprocess.run(["systemctl", "is-enabled", "scx.service"], capture_output=True, text=True, timeout=2)
            r_ac = subprocess.run(["systemctl", "is-active", "scx.service"], capture_output=True, text=True, timeout=2)
            is_enabled = r_en.returncode == 0
            is_active = r_ac.stdout.strip() == "active"

        if is_enabled and is_active:
            polkit_helper.systemctl_system("restart", "scx.service")
        elif not is_enabled and not is_active:
            polkit_helper.systemctl_system("enable", "scx.service", now=True)
        elif is_enabled and not is_active:
            polkit_helper.systemctl_system("start", "scx.service")
        else:
            polkit_helper.systemctl_system("enable", "scx.service")
            polkit_helper.systemctl_system("restart", "scx.service")
        if wait_timeout > 0:
            ok_wait, detail = _wait_scx_convergence(scheduler, installed=installed, timeout=wait_timeout)
            if not ok_wait:
                return False, detail
        return True, tr(f"sched_ext service active ({scheduler})", f"已切换并启动 sched_ext 调度器（{scheduler}）")
    except Exception as err:
        return False, str(err)


def main(argv: list[str] | None = None) -> int:
    args = sys.argv[1:] if argv is None else argv
    if args == ["color-pick"]:
        ok, msg = color_pick()
        print(msg, file=sys.stdout if ok else sys.stderr)
        return 0 if ok else 1
    if args in (["ocr"], ["ocr-clipboard"]):
        ok, msg = ocr_clipboard()
        print(msg, file=sys.stdout if ok else sys.stderr)
        return 0 if ok else 1
    print("Usage: system_tweaks_backend.py {color-pick|ocr}", file=sys.stderr)
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
