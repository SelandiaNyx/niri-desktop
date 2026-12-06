#!/usr/bin/env python3
"""Unified Frontend ↔ Backend Capability Registry.

Core architectural laws:
1. ZERO fake stubs: EVERY registered capability has ``wired=True`` and executes
   a real user-space or allow-listed Polkit backend.
2. "Chef does not cook -> Menu cannot be ordered": if a required Arch package
   is missing, the control is locked (`available=False`, disabled in GTK, and
   boolean switches never claim True).
3. "Not on the menu -> Chef does not cook": every key in ``CAPABILITIES``
   corresponds 1:1 with a real ``omni_*`` control in the Control Center and
   ``frontend_state.DEFAULTS`` (enforced by AST tests).
"""
from __future__ import annotations

from dataclasses import dataclass
import shutil
from typing import Iterable

import _sys_common
from i18n import tr
import software_deps

# Package -> primary binary lookup for fast dual verification (pacman DB + PATH).
_PKG_BINARIES: dict[str, str] = {
    dep.package: dep.binary
    for items in software_deps.SUBMENU_DEPS.values()
    for dep in items
}
_PKG_BINARIES.update({
    "steam": "steam",
    "lutris": "lutris",
    "wine": "wine",
    "gamescope": "gamescope",
    "mangohud": "mangohud",
    "gamemode": "gamemoded",
    "waydroid": "waydroid",
    "scrcpy": "scrcpy",
    "rclone": "rclone",
    "nvtop": "nvtop",
    "fwupd": "fwupdmgr",
    "gnome-disk-utility": "gnome-disks",
    "virt-manager": "virt-manager",
    "ollama": "ollama",
    "wlsunset": "wlsunset",
    "networkmanager": "nmcli",
    "wireplumber": "wpctl",
    "cliphist": "cliphist",
    "niri": "niri",
    "pipewire": "pw-metadata",
    "swaync": "swaync-client",
    "swaylock": "swaylock",
    "eww": "eww",
    "ddcutil": "ddcutil",
    "easyeffects": "easyeffects",
    "tesseract": "tesseract",
    "earlyoom": "earlyoom",
    "scx-scheds": "scx_lavd",
    "tailscale": "tailscale",
    "openssh": "sshd",
    "sunshine": "sunshine",
    "syncthing": "syncthing",
    "snapper": "snapper",
    "grub-btrfs": "grub-btrfsd",
    "libvirt": "virsh",
    "bluez": "",
    "power-profiles-daemon": "powerprofilesctl",
})


@dataclass(frozen=True)
class Capability:
    key: str
    requires: tuple[str, ...] = ()
    any_of: bool = False
    wired: bool = True
    default: object = False
    note_en: str = ""
    note_zh: str = ""


def _cap(key: str, default: object = False, *, requires: tuple[str, ...] = (),
         any_of: bool = False, wired: bool = True, note_en: str = "", note_zh: str = "") -> Capability:
    return Capability(
        key=key,
        requires=requires,
        any_of=any_of,
        wired=wired,
        default=default,
        note_en=note_en,
        note_zh=note_zh,
    )


# ---------------------------------------------------------------------------
# Complete 1:1 Registry of EVERY omni_* control key across Control Center.
# 100% wired=True — zero dead/fake stub switches!
# ---------------------------------------------------------------------------
_REGISTRY_LIST: tuple[Capability, ...] = (
    # --- Performance & Dynamic Mode Engine (panel_performance.py) ---
    _cap("perf.auto_dynamic", True, requires=("power-profiles-daemon",), wired=True),
    _cap("perf.work_mode", "balanced", requires=("power-profiles-daemon",), wired=True),
    _cap("perf.gaming_vrr", True, requires=("niri",), wired=True),
    _cap("perf.gaming_low_latency_audio", True, requires=("pipewire",), wired=True),
    _cap("perf.gaming_auto_dnd", True, requires=("swaync",), wired=True),
    _cap("perf.gaming_mute_wallpaper", True, wired=True),
    _cap("perf.gaming_pause_wallpaper", False, wired=True),
    _cap("perf.scx_scheduler", "disabled", requires=("scx-scheds",), wired=True),
    _cap("perf.earlyoom_enabled", True, requires=("earlyoom",), wired=True),
    _cap("perf.swappiness", 180, wired=True),

    # --- Gaming & Compatibility Layer (panel_gaming.py — least-change desktop/host scope only) ---
    _cap("gaming.mangohud_preset", "compact", requires=("mangohud",), wired=True),
    _cap("gaming.mangohud_position", "top-left", requires=("mangohud",), wired=True),
    _cap("gaming.waydroid_multiwindow", False, requires=("waydroid",), wired=True),
    _cap("gaming.waydroid_clipboard", False, requires=("waydroid",), wired=True),

    # --- Network, VPN & Proxy (panel_network.py) ---
    _cap("net.metered", False, requires=("networkmanager",), wired=True),
    _cap("net.dns_preset", "auto", requires=("networkmanager",), wired=True),
    _cap("net.ipv6_mode", "auto", requires=("networkmanager",), wired=True),
    _cap("net.tailscale_active", False, requires=("tailscale",), wired=True),
    _cap("net.proxy_mode", "direct", wired=True),
    _cap("net.proxy_http", "127.0.0.1:7897", wired=True),
    _cap("net.proxy_socks", "127.0.0.1:7897", wired=True),
    _cap("net.proxy_bypass", "localhost,127.0.0.1,192.168.0.0/16,10.0.0.0/8", wired=True),

    # --- Bluetooth (panel_bluetooth.py) ---
    _cap("bt.discoverable_timeout", 180, requires=("bluez",), wired=True),

    # --- Remote, Stream & Sync (panel_remote.py) ---
    _cap("remote.sunshine_enabled", False, requires=("sunshine",), wired=True),
    _cap("remote.sshd_enabled", False, requires=("openssh",), wired=True),
    _cap("remote.syncthing_enabled", False, requires=("syncthing",), wired=True),
    _cap("remote.scrcpy_bitrate", 16, requires=("scrcpy",), wired=True),
    _cap("remote.scrcpy_audio", True, requires=("scrcpy",), wired=True),
    _cap("remote.scrcpy_turn_screen_off", True, requires=("scrcpy",), wired=True),

    # --- Displays (display_controls.py) ---
    _cap("displays.ddc_contrast", 50, requires=("ddcutil",), wired=True),

    # --- Sound & PipeWire (panel_audio.py) ---
    _cap("sound.pw_samplerate", "48000", requires=("pipewire",), wired=True),
    _cap("sound.pw_quantum", "1024", requires=("pipewire",), wired=True),
    _cap("sound.easyeffects_enabled", False, requires=("easyeffects",), wired=True),

    # --- Desktop, Top Bar & Compositor (desktop_controls.py) ---
    _cap("desktop.bar_show_perf", True, requires=("eww",), wired=True),
    _cap("desktop.bar_show_telemetry", True, requires=("eww",), wired=True),
    _cap("desktop.bar_show_network", True, requires=("eww",), wired=True),
    _cap("desktop.bar_show_bt", True, requires=("eww",), wired=True),
    _cap("desktop.bar_show_tray", True, requires=("eww",), wired=True),
    _cap("desktop.island_clock_24h", True, requires=("eww",), wired=True),
    _cap("desktop.island_show_date", True, requires=("eww",), wired=True),
    _cap("desktop.island_timeout_sec", 6, requires=("eww",), wired=True),
    _cap("desktop.anim_speed", 1.0, requires=("niri",), wired=True),
    _cap("desktop.overview_zoom", 50, requires=("niri",), wired=True),

    # --- Storage (panel_storage.py) ---
    _cap("storage.fstrim_timer", True, wired=True),

    # --- Appearance (panel_appearance.py) ---
    _cap("appearance.icon_theme", "Adwaita", wired=True),
    _cap("appearance.cursor_theme", "Adwaita", wired=True),
    _cap("appearance.corner_radius", 12, requires=("niri",), wired=True),

    # --- Capture, OCR & Clipboard (panel_capture.py) ---
    _cap("capture.save_dir", "~/Pictures/Screenshots", requires=("niri",), wired=True),
    _cap("capture.ocr_lang", "chi_sim+eng", requires=("tesseract",), wired=True),
    _cap("capture.picker_format", "hex", requires=("niri",), wired=True),
    _cap("capture.clip_store_images", True, requires=("cliphist",), wired=True),
    _cap("capture.clip_wipe_on_lock", False, requires=("cliphist",), wired=True),

    # --- Backup & Snapshots (panel_backup.py) ---
    _cap("backup.snapper_timeline", True, requires=("snapper",), wired=True),
    _cap("backup.grub_btrfs_sync", True, requires=("grub-btrfs",), wired=True),

    # --- Virtualization & Local AI (panel_virtualization.py) ---
    _cap("vm.libvirt_autostart", False, requires=("libvirt",), wired=True),
    _cap("vm.ollama_autostart", False, requires=("ollama",), wired=True),

    # --- Security & Privacy (panel_security.py) ---
    _cap("security.kill_mic", False, requires=("wireplumber",), wired=True),

    # --- Power & Lockscreen (system_controls.py) ---
    _cap("power.lock_blur", True, requires=("swaylock",), wired=True),
    _cap("power.lock_show_failed", True, requires=("swaylock",), wired=True),

    # --- Notifications & Focus (system_controls.py) ---
    _cap("notif.focus_mode", "off", requires=("swaync",), wired=True),
    _cap("notif.toast_timeout", 6, requires=("swaync",), wired=True),
    _cap("notif.island_preview", True, requires=("eww", "swaync"), wired=True),

    # --- Preferences (panel_preferences.py) ---
    _cap("prefs.clock_24h", True, wired=True),
    _cap("prefs.show_lunar", True, wired=True),
)

CAPABILITIES: dict[str, Capability] = {cap.key: cap for cap in _REGISTRY_LIST}
DEFAULTS: dict[str, object] = {cap.key: cap.default for cap in _REGISTRY_LIST}

# Authoritative 1:1 mapping of every capability key -> config_files_backend spec_id (or None).
_EXPLICIT_BINDINGS: dict[str, str | None] = {
    "perf.gaming_vrr": "niri.games",
    "perf.scx_scheduler": "sys.scx",
    "perf.earlyoom_enabled": "sys.earlyoom",
    "perf.swappiness": "sys.sysctl_zram",
    "net.proxy_mode": "desk.proxy",
    "net.proxy_http": "desk.proxy",
    "net.proxy_socks": "desk.proxy",
    "net.proxy_bypass": "desk.proxy",
    "bt.discoverable_timeout": "sys.bluetooth",
    "sound.pw_samplerate": "desk.pipewire",
    "sound.pw_quantum": "desk.pipewire",
    "desktop.anim_speed": "niri.animations",
    "desktop.overview_zoom": "niri.animations",
    "appearance.cursor_theme": "niri.input",
    "appearance.corner_radius": "niri.windows",
    "capture.save_dir": "niri.startup",
    "power.lock_blur": "desk.swaylock",
    "power.lock_show_failed": "desk.swaylock",
    "notif.toast_timeout": "desk.swaync",
}
BINDINGS: dict[str, str | None] = {
    cap.key: _EXPLICIT_BINDINGS.get(cap.key) for cap in _REGISTRY_LIST
}


def probe_live_value(key: str):
    """Probe the authoritative live system value for ``key`` (never raises)."""
    import live_probe
    return live_probe.probe_live_value(key)


def probe_live_values(keys: Iterable[str]) -> dict:
    """Batch-probe authoritative live system values within the <= 2.5 s budget."""
    import live_probe
    return live_probe.probe_live_values(keys)


def is_pkg_installed(
    pkg: str,
    *,
    installed_pkgs: set[str] | None = None,
    allow_binary_fallback: bool | None = None,
) -> bool:
    pkgs = software_deps.installed_pacman_packages() if installed_pkgs is None else installed_pkgs
    if pkg in pkgs:
        return True
    use_binary = (installed_pkgs is None) if allow_binary_fallback is None else bool(allow_binary_fallback)
    binary = _PKG_BINARIES.get(pkg, "")
    if use_binary and binary and shutil.which(binary):
        return True
    if use_binary and pkg == "scx-scheds":
        try:
            import live_probe
            if live_probe.installed_scx_names():
                return True
        except (ImportError, OSError):
            pass
    return False


def check_packages(requires: tuple[str, ...], *, any_of: bool = False,
                   installed_pkgs: set[str] | None = None) -> tuple[bool, list[str]]:
    """Return ``(satisfied, missing_pkgs)`` for a package requirement list."""
    if not requires:
        return True, []
    pkgs = software_deps.installed_pacman_packages() if installed_pkgs is None else installed_pkgs
    allow_bin = installed_pkgs is None
    missing = [p for p in requires if not is_pkg_installed(p, installed_pkgs=pkgs, allow_binary_fallback=allow_bin)]
    if any_of:
        if len(missing) < len(requires):
            return True, []
        return False, list(requires)
    return len(missing) == 0, missing


def status(key: str, *, installed_pkgs: set[str] | None = None) -> dict:
    """Evaluate Chef ↔ Menu readiness for a capability key."""
    cap = CAPABILITIES.get(key)
    if cap is None:
        return {
            "key": key,
            "registered": False,
            "installed": False,
            "wired": False,
            "available": False,
            "any_of": False,
            "missing": [],
            "badge": tr("Unregistered", "未注册"),
            "badge_kind": "warn",
            "reason": tr("Control is not registered in backend capability registry.", "该菜单项未在后端能力表注册，已禁止操作。"),
        }

    installed, missing = check_packages(cap.requires, any_of=cap.any_of, installed_pkgs=installed_pkgs)
    available = installed and cap.wired
    if not installed:
        miss_txt = " / ".join(missing) if cap.any_of else ", ".join(missing)
        badge = tr(f"Needs {miss_txt}", f"缺 {miss_txt}")
        badge_kind = "warn"
        reason = tr(
            f"Software not installed ({miss_txt}); click Install next to this module.",
            f"未安装所需软件（{miss_txt}），请点击本模块旁的安装按钮。",
        )
    elif not cap.wired:
        badge = tr("Locked · No backend", "待接后端")
        badge_kind = ""
        reason = tr(cap.note_en, cap.note_zh) if cap.note_en else tr(
            "Control unavailable until its backend handler is connected.",
            "后端处理程序未接入，此项暂不可用。",
        )
    else:
        badge = tr("LIVE", "已接入")
        badge_kind = "ok"
        reason = tr("Backend active and ready.", "后端与软件均已就绪，可实时生效。")

    return {
        "key": key,
        "registered": True,
        "installed": installed,
        "wired": cap.wired,
        "available": available,
        "any_of": bool(cap.any_of),
        "missing": missing,
        "badge": badge,
        "badge_kind": badge_kind,
        "reason": reason,
    }


def apply_value(key: str, value, *, installed_pkgs: set[str] | None = None) -> tuple[bool, str]:
    """Persist & execute the real backend chef for ``key``. Refuses if unavailable."""
    st = status(key, installed_pkgs=installed_pkgs)
    if not st["available"]:
        return False, st["reason"]

    import frontend_state

    prev = frontend_state.get(key, DEFAULTS.get(key))
    paired_key = (
        "prefs.clock_24h"
        if key == "desktop.island_clock_24h"
        else ("desktop.island_clock_24h" if key == "prefs.clock_24h" else None)
    )
    paired_prev = frontend_state.get(paired_key, DEFAULTS.get(paired_key)) if paired_key else None

    def _rollback() -> None:
        frontend_state.set_value(key, prev)
        if paired_key is not None:
            frontend_state.set_value(paired_key, paired_prev)

    frontend_state.set_value(key, value)
    try:
        ok, msg = _apply_value_inner(key, value, prev=prev, installed_pkgs=installed_pkgs)
    except BaseException:
        _rollback()
        raise
    if not ok:
        _rollback()
    return ok, msg


def _apply_value_inner(key: str, value, *, prev, installed_pkgs: set[str] | None = None) -> tuple[bool, str]:
    import frontend_state
    import system_tweaks_backend as tweaks

    # 1. Performance & Dynamic Mode Engine
    if key == "perf.gaming_vrr":
        import performance_backend
        ok_rule, msg_rule = tweaks.set_gaming_vrr_rule(bool(value))
        if not ok_rule:
            return False, msg_rule
        try:
            performance_backend.set_auto_policy(gaming_vrr=bool(value))
        except Exception:
            try:
                tweaks.set_gaming_vrr_rule(bool(prev))
            except Exception as rb_err:
                _sys_common.debug_log(__name__, "rollback gaming_vrr KDL rule", rb_err)
            raise
        tweaks.notify_bar_prefs_changed()
        return True, tr("Gaming VRR rule & policy updated", "游戏 VRR 规则与动态策略已生效")
    if key in ("perf.auto_dynamic", "perf.work_mode",
               "perf.gaming_low_latency_audio", "perf.gaming_auto_dnd",
               "perf.gaming_mute_wallpaper", "perf.gaming_pause_wallpaper"):
        import performance_backend
        field = key.split(".", 1)[1]
        st = performance_backend.set_auto_policy(**{field: value})
        if (
            key == "perf.gaming_low_latency_audio"
            and isinstance(st, dict)
            and "subsystems_applied" not in st
            and st.get("mode") in ("gaming", "performance")
        ):
            performance_backend._apply_pipewire_quantum(st["mode"] if value else "balanced")
        tweaks.notify_bar_prefs_changed()
        return True, tr("Dynamic performance policy updated", "动态性能策略已实时生效")
    if key == "perf.scx_scheduler":
        return tweaks.set_scx_scheduler(str(value))
    if key == "perf.earlyoom_enabled":
        return tweaks.set_system_service("earlyoom.service", bool(value))
    if key == "perf.swappiness":
        return tweaks.set_swappiness(int(value))

    # 2. Gaming & Waydroid (strictly display-only MangoHud template + Waydroid host integration)
    if key == "gaming.waydroid_multiwindow":
        import gaming_backend
        return gaming_backend.set_waydroid_multiwindow(bool(value))
    if key == "gaming.waydroid_clipboard":
        import gaming_backend
        return gaming_backend.set_waydroid_clipboard(bool(value))
    if key in ("gaming.mangohud_preset", "gaming.mangohud_position"):
        import gaming_backend
        ok = gaming_backend.sync_mangohud_config(frontend_state.export_all(), installed_pkgs=installed_pkgs)
        if not ok:
            return False, tr("MangoHud is not installed", "未安装 MangoHud")
        return True, tr("Updated MangoHud display style (MangoHud.conf)", "已更新 MangoHud 叠层外观模板（MangoHud.conf）")

    # 3. Network, VPN & Proxy
    if key == "net.metered":
        return tweaks.apply_nm_policy(metered=bool(value))
    if key == "net.dns_preset":
        return tweaks.apply_nm_policy(dns_preset=str(value))
    if key == "net.ipv6_mode":
        return tweaks.apply_nm_policy(ipv6_mode=str(value))
    if key == "net.tailscale_active":
        import polkit_helper
        try:
            polkit_helper.tailscale_toggle(bool(value))
            return True, tr("Tailscale updated", "Tailscale 状态已更新")
        except Exception as err:
            return False, str(err) or type(err).__name__
    if key.startswith("net.proxy_"):
        return tweaks.apply_proxy_settings()

    # 4. Bluetooth
    if key == "bt.discoverable_timeout":
        return tweaks.set_bt_discoverable_timeout(int(value))

    # 5. Remote, Stream & Sync
    if key == "remote.sshd_enabled":
        return tweaks.set_system_service("sshd.service", bool(value))
    if key == "remote.sunshine_enabled":
        import live_probe
        unit = live_probe.resolve_sunshine_unit()
        return tweaks.set_user_service(unit, bool(value))
    if key == "remote.syncthing_enabled":
        return tweaks.set_user_service("syncthing.service", bool(value))
    if key.startswith("remote.scrcpy_"):
        return True, tr("Scrcpy launch flags updated", "已更新 Scrcpy 启动参数")

    # 6. Displays
    if key == "displays.ddc_contrast":
        return tweaks.set_ddc_contrast(int(value))

    # 7. Sound & PipeWire
    if key == "sound.pw_samplerate":
        return tweaks.apply_pipewire_settings(samplerate=str(value))
    if key == "sound.pw_quantum":
        return tweaks.apply_pipewire_settings(quantum=str(value))
    if key == "sound.easyeffects_enabled":
        return tweaks.set_easyeffects_enabled(bool(value))

    # 8. Desktop, Top Bar & Compositor
    if key.startswith("desktop.bar_") or key.startswith("desktop.island_"):
        if key == "desktop.island_clock_24h":
            frontend_state.set_value("prefs.clock_24h", bool(value))
        return tweaks.notify_bar_prefs_changed()
    if key == "desktop.anim_speed":
        return tweaks.set_compositor_tweaks(anim_speed=float(value))
    if key == "desktop.overview_zoom":
        return tweaks.set_compositor_tweaks(overview_zoom=int(value))

    # 9. Storage
    if key == "storage.fstrim_timer":
        return tweaks.set_system_service("fstrim.timer", bool(value))

    # 10. Appearance
    if key == "appearance.icon_theme":
        return tweaks.set_icon_or_cursor_theme(icon_theme=str(value))
    if key == "appearance.cursor_theme":
        return tweaks.set_icon_or_cursor_theme(cursor_theme=str(value))
    if key == "appearance.corner_radius":
        return tweaks.set_window_corner_radius(int(value))

    # 11. Capture, OCR & Clipboard
    if key == "capture.save_dir":
        return tweaks.set_screenshot_dir(str(value))
    if key in ("capture.ocr_lang", "capture.picker_format", "capture.clip_wipe_on_lock"):
        return True, tr("Capture preference saved", "截屏/识字/剪贴板偏好已生效")
    if key == "capture.clip_store_images":
        return tweaks.set_clip_store_images(bool(value))

    # 12. Backup & Snapshots
    if key == "backup.snapper_timeline":
        ok, msg = tweaks.set_system_service("snapper-timeline.timer", bool(value))
        if not ok:
            return ok, msg
        if bool(value):
            ok_clean, msg_clean = tweaks.set_system_service("snapper-cleanup.timer", True)
            if not ok_clean:
                try:
                    tweaks.set_system_service("snapper-timeline.timer", False)
                except Exception as rb_err:
                    _sys_common.debug_log(__name__, "rollback snapper-timeline.timer", rb_err)
                return False, msg_clean
            return True, tr(
                "snapper-timeline.timer & snapper-cleanup.timer enabled",
                "已联动启用 snapper-timeline.timer 与 snapper-cleanup.timer",
            )
        return ok, msg
    if key == "backup.grub_btrfs_sync":
        return tweaks.set_system_service("grub-btrfsd.service", bool(value))

    # 13. Virtualization & Local AI
    if key == "vm.libvirt_autostart":
        import subprocess
        import live_probe
        unit = live_probe.resolve_libvirt_socket()
        if bool(value) and shutil.which("systemctl"):
            other = "libvirtd.socket" if unit == "virtqemud.socket" else "virtqemud.socket"
            try:
                r_act = subprocess.run(["systemctl", "is-active", other], capture_output=True, text=True, timeout=2)
                r_en = subprocess.run(["systemctl", "is-enabled", other], capture_output=True, text=True, timeout=2)
                if r_act.stdout.strip() == "active" or r_en.stdout.strip() in ("enabled", "enabled-runtime"):
                    return False, tr(
                        f"Conflicting {other} is active/enabled; disable {other} before enabling {unit}",
                        f"检测到互斥的 {other} 已启用或运行，请先禁用 {other} 再启用 {unit}",
                    )
            except (OSError, subprocess.SubprocessError):
                pass
        return tweaks.set_system_service(unit, bool(value))
    if key == "vm.ollama_autostart":
        return tweaks.set_system_service("ollama.service", bool(value))

    # 14. Security
    if key == "security.kill_mic":
        return tweaks.set_mic_muted(bool(value))

    # 15. Power & Lockscreen
    if key in ("power.lock_blur", "power.lock_show_failed"):
        return tweaks.sync_swaylock_options()

    # 16. Notifications
    if key == "notif.focus_mode":
        return tweaks.apply_focus_mode(str(value))
    if key == "notif.toast_timeout":
        return tweaks.set_swaync_timeout(int(value))
    if key == "notif.island_preview":
        return tweaks.notify_bar_prefs_changed()

    # 17. Preferences
    if key == "prefs.clock_24h":
        frontend_state.set_value("desktop.island_clock_24h", bool(value))
        return tweaks.notify_bar_prefs_changed()
    if key == "prefs.show_lunar":
        return True, tr("Calendar lunar display updated", "日历农历显示偏好已更新")

    return True, tr("Updated", "已更新")
