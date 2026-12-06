"""Quick controls: connectivity tiles, brightness, scale and power profile.

Mixed into ``panel.Panel``; methods rely on the panel's shared state
(``self.work``, ``self.feedback`` and the widgets built in ``__init__``).
"""
from __future__ import annotations

import re

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
gi.require_version("GtkLayerShell", "0.1")
from gi.repository import GLib

from _panel_runtime import guarded, set_combo_choices
import bluetooth_backend
from i18n import tr, tr_legacy
from panel_support import DESKTOP, power_runtime_state, probe

_ACTIVE_PROFILE_RE = re.compile(r"^\s*\*\s*(power-saver|balanced|performance):", re.MULTILINE)
_AVAIL_PROFILE_RE = re.compile(r"^\s*\*?\s*(power-saver|balanced|performance):", re.MULTILINE)
_WPCTL_VOL_RE = re.compile(r"Volume:\s*([\d.]+)")


def _read_bluetooth_quick_state() -> dict | None:
    st = bluetooth_backend.read_state()
    if not isinstance(st, dict):
        return None
    adapter = st.get("adapter")
    rfkill = st.get("rfkill") if isinstance(st.get("rfkill"), dict) else {}
    if isinstance(adapter, dict):
        return {
            **adapter,
            "soft_blocked": bool(adapter.get("soft_blocked") or adapter.get("power_state") == "off-blocked" or rfkill.get("soft_blocked")),
            "hard_blocked": bool(adapter.get("hard_blocked") or rfkill.get("hard_blocked")),
        }
    if rfkill.get("present"):
        return {
            "path": None,
            "powered": False,
            "name": tr("Bluetooth", "蓝牙"),
            "soft_blocked": bool(rfkill.get("soft_blocked")),
            "hard_blocked": bool(rfkill.get("hard_blocked")),
            "error": str(st.get("error") or ""),
        }
    err = str(st.get("error") or "")
    return {"path": None, "powered": False, "error": err} if err else None


class QuickControlsPage:
    def refresh_control(self):
        if not self.alive or self.mode != "control":
            return GLib.SOURCE_REMOVE
        if not self.page_visible('quick'):
            return GLib.SOURCE_CONTINUE
        if self.refreshing:
            return GLib.SOURCE_CONTINUE
        self.refreshing = True

        def read():
            import concurrent.futures
            import brightness
            import network_backend
            import night_light
            import performance_backend as perf_backend
            queries = {
                "wifi": ["nmcli", "radio", "wifi"],
                "dnd": ["swaync-client", "--skip-wait", "-D"],
                "notifications": ["swaync-client", "--skip-wait", "-c"],
                "volume": ["wpctl", "get-volume", "@DEFAULT_AUDIO_SINK@"],
                "microphone": ["wpctl", "get-volume", "@DEFAULT_AUDIO_SOURCE@"],
                "profiles": ["powerprofilesctl", "list"],
            }
            with concurrent.futures.ThreadPoolExecutor(max_workers=3) as executor:
                tasks = {key: executor.submit(probe, value) for key, value in queries.items()}
                tasks["bluetooth"] = executor.submit(_read_bluetooth_quick_state)
                tasks["power_runtime"] = executor.submit(power_runtime_state)
                tasks["brightness"] = executor.submit(brightness.read_state)
                if getattr(self, "quick_sampler", None) is not None:
                    tasks["quick_metrics"] = executor.submit(self.quick_sampler.sample)
                results = {key: value.result() for key, value in tasks.items()}
            results["airplane"] = network_backend.read_airplane_mode(wifi_state=results.get("wifi"))
            results["volume_max"] = perf_backend.audio_volume_max_percent()
            results["gaming_mode"] = perf_backend.read_state().get("mode") == "gaming"
            results["night_light"] = night_light.load_settings()
            active = _ACTIVE_PROFILE_RE.search(results.get("profiles") or "")
            results["profile"] = active.group(1) if active else None
            return results
        self.work(read, self.apply_control, self.control_error)
        return GLib.SOURCE_CONTINUE

    def control_error(self, error):
        self.refreshing = False
        self.finish_manual_control_refresh()
        self.feedback(error, True)

    def finish_manual_control_refresh(self):
        if self.manual_control_refresh:
            self.manual_control_refresh = False
            button = getattr(self, 'quick_refresh_button', None)
            if button is not None:
                button.set_sensitive(True)

    def manual_refresh_control(self):
        """Give the explicit Quick refresh click an immediate disabled state."""
        if not self.alive or self.mode != "control" or self.refreshing:
            return
        self.manual_control_refresh = True
        button = getattr(self, 'quick_refresh_button', None)
        if button is not None:
            button.set_sensitive(False)
        self.refresh_control()
        if not self.refreshing:
            self.finish_manual_control_refresh()

    def set_tile(self, key, available, active, state):
        tile, text = self.tiles[key]
        self.updating_tiles = True
        try:
            tile.set_active(active and available)
        finally:
            self.updating_tiles = False
        tile.set_sensitive(available)
        text.set_text(state)
        tile.set_tooltip_text(state)
        context = self.tile_groups[key].get_style_context()
        (context.add_class if active and available else context.remove_class)("active")

    def apply_quick_metrics(self, data):
        labels = getattr(self, "quick_pulse", None)
        if not data or not labels:
            return
        from metrics import format_rate
        cpu = data.get("cpu_percent")
        memory = (data.get("memory") or {}).get("percent")
        network = data.get("network") or {}
        down, up = network.get("down_bps"), network.get("up_bps")
        temperatures = [item for item in (data.get("temperatures") or [])
                        if item.get("celsius") is not None]
        hottest = max(temperatures, key=lambda item: item["celsius"]) if temperatures else None
        labels["cpu"].set_text(f"{cpu:.0f}%" if cpu is not None else "—")
        labels["memory"].set_text(f"{memory:.0f}%" if memory is not None else "—")
        if "gpu" in labels:
            gpus = data.get("gpus") or []
            measured = [g for g in gpus if g.get("percent") is not None]
            gpu = max(measured, key=lambda g: g["percent"]) if measured else (gpus[0] if gpus else None)
            if gpu and gpu.get("percent") is not None:
                labels["gpu"].set_text(f"{gpu['percent']:.0f}%")
            elif gpu and gpu.get("temperature") is not None:
                labels["gpu"].set_text(f"{gpu['temperature']:.0f}°C")
            else:
                labels["gpu"].set_text("—")
        labels["network"].set_text(f"↓{format_rate(down)} ↑{format_rate(up)}"
                                   if down is not None or up is not None else "—")
        labels["temp"].set_text(f"{hottest['celsius']:.0f}°C" if hottest else "—")

    def _sync_quick_aux_tile(self, tile_ref, active: bool, label_txt: str):
        if tile_ref is None:
            return
        toggle, lbl, group = tile_ref
        with guarded(self, "updating_tiles"):
            toggle.set_active(bool(active))
        lbl.set_text(label_txt)
        ctx = group.get_style_context()
        (ctx.add_class if active else ctx.remove_class)("active")

    def apply_control(self, state):
        self.refreshing = False
        self.finish_manual_control_refresh()
        state = state or {}
        self.state = state
        self.apply_quick_metrics(state.get("quick_metrics"))
        wifi = state.get("wifi")
        self.set_tile("wifi", wifi in ("enabled", "disabled"), wifi == "enabled",
                      {"enabled": tr_legacy("Enabled · 已开启"), "disabled": tr_legacy("Off · 已关闭")}.get(wifi, tr_legacy("Unavailable · 不可用")))
        airplane_tile = getattr(self, "airplane_tile", None)
        if airplane_tile is not None and "airplane" in state:
            air_on = bool(state.get("airplane"))
            self._sync_quick_aux_tile(airplane_tile, air_on, tr("Radios Off", "射频已关") if air_on else tr("Off", "已关闭"))
        aux_tiles = getattr(self, "aux_tiles", None) or {}
        if "gamemode" in aux_tiles and "gaming_mode" in state:
            is_gm = bool(state.get("gaming_mode"))
            self._sync_quick_aux_tile(aux_tiles["gamemode"], is_gm, tr("Gaming", "游戏模式") if is_gm else tr("Balanced", "平衡模式"))
        if "nightlight" in aux_tiles and isinstance(state.get("night_light"), dict):
            nl = state["night_light"]
            nl_btn = aux_tiles["nightlight"][0]
            if nl_btn.get_sensitive():
                nl_on = bool(nl.get("enabled"))
                self._sync_quick_aux_tile(aux_tiles["nightlight"], nl_on,
                                          f"{nl.get('kelvin', 4200)}K" if nl_on else tr("Off", "已关闭"))
        if "micmute" in aux_tiles and state.get("microphone") is not None:
            mic_btn = aux_tiles["micmute"][0]
            if mic_btn.get_sensitive():
                mic_muted = "MUTED" in (state.get("microphone") or "")
                self._sync_quick_aux_tile(aux_tiles["micmute"], mic_muted,
                                          tr("Muted", "已静音") if mic_muted else tr("Active", "收音中"))
        bluetooth = state.get("bluetooth") or {}
        bt_path = bluetooth.get("path")
        bt_on = bool(bluetooth.get("powered", False))
        bt_hard = bool(bluetooth.get("hard_blocked", False))
        bt_soft = bool(bluetooth.get("soft_blocked", False)) or bluetooth.get("power_state") == "off-blocked"
        bt_available = bool((bt_path and (bt_on or not bt_hard)) or (bt_soft and not bt_hard))
        if bt_on:
            bt_label = tr("Enabled", "已开启")
            bt_tip = str(bluetooth.get("name") or tr("Bluetooth enabled", "蓝牙已开启"))
        elif bt_hard:
            bt_label = tr("HW blocked", "硬件已锁定")
            bt_tip = tr(
                "Bluetooth is locked by a hardware kill switch (rfkill hard block).",
                "蓝牙已被硬件开关锁定（rfkill 硬禁用），请先关闭物理开关或 BIOS 锁定。",
            )
        elif bt_soft:
            bt_label = tr("Soft blocked", "已软禁用")
            bt_tip = tr(
                "Bluetooth is soft-blocked (rfkill). Click to unblock and enable (Wi-Fi untouched).",
                "蓝牙已软禁用（rfkill）。点击将自动解除蓝牙禁用并开启（不影响 Wi-Fi）。",
            )
        elif bt_path:
            bt_label = tr("Off", "已关闭")
            bt_tip = str(bluetooth.get("name") or tr("Bluetooth off", "蓝牙已关闭"))
        else:
            bt_label = tr("No adapter", "无适配器")
            bt_tip = str(bluetooth.get("error") or bluetooth.get("name") or tr("No Bluetooth controller", "未检测到蓝牙控制器"))
        self.set_tile("bluetooth", bt_available, bt_on, bt_label)
        self.tiles["bluetooth"][0].set_tooltip_text(bt_tip)
        dnd = (state.get("dnd") or "").lower()
        self.set_tile("dnd", dnd in ("true", "false"), dnd == "true",
                      {"true": tr("Silenced", "已勿扰"), "false": tr("All notifications", "接收通知")}.get(dnd, tr("Unavailable", "不可用")))
        count = state.get("notifications")
        self.notification_button.set_tooltip_text(tr(f"Notifications {count}", f"通知 {count}") if count and count.isdigit() else tr("Notifications", "通知"))
        self.notification_button.get_child().get_children()[-1].set_text(
            tr(f"Notifications {min(int(count), 99)}", f"通知 {min(int(count), 99)}") if count and count.isdigit() and int(count) else tr("Notifications", "通知"))
        self.notification_button.set_sensitive(count is not None)
        power = state.get("power_runtime") or {}
        self.set_tile("idle", power.get("available", False), power.get("awake", False),
                      power.get("label", tr("Unavailable", "不可用")))
        self.tiles["idle"][0].set_tooltip_text(power.get("detail", ""))
        volume_max = state.get("volume_max")
        if volume_max is None:
            import performance_backend as perf_backend
            volume_max = perf_backend.audio_volume_max_percent()
        with guarded(self, "updating_scales"):
            for key in ("volume", "microphone"):
                raw = state.get(key) or ""
                match = _WPCTL_VOL_RE.search(raw)
                self.scales[key].set_sensitive(bool(match))
                self.mute_buttons[key].set_sensitive(bool(match))
                limit = volume_max if key == "volume" else 100
                if key == "volume":
                    self.scales[key].set_range(0, limit)
                if match:
                    value = round(float(match.group(1)) * 100)
                    if key not in self.scale_timers and key not in self.dragging_scales:
                        self.scales[key].set_value(min(value, limit))
                    self.scale_values[key].set_text(f"{value}%")
                    self.mute_buttons[key].set_tooltip_text(tr_legacy("Unmute · 取消静音") if "MUTED" in raw else tr_legacy("Mute · 静音"))
                    context = self.mute_buttons[key].get_style_context()
                    (context.add_class if "MUTED" in raw else context.remove_class)("muted")
                else:
                    self.scale_values[key].set_text(tr("N/A", "不可用"))
            self.apply_brightness(state.get("brightness") or {})
            profiles_raw = state.get("profiles") or ""
            profile = state.get("profile")
            if profile is None and profiles_raw:
                active = _ACTIVE_PROFILE_RE.search(profiles_raw)
                profile = active.group(1) if active else None
            available_profiles = _AVAIL_PROFILE_RE.findall(profiles_raw)
            prof_rows = [
                (name, title)
                for name, title in (
                    ("power-saver", tr_legacy("Power saver · 节能")),
                    ("balanced", tr_legacy("Balanced · 平衡")),
                    ("performance", tr_legacy("Performance · 性能")),
                )
                if name in available_profiles
            ]
            if not self.profile_combo.get_property("popup-shown"):
                set_combo_choices(self.profile_combo, prof_rows, preferred=profile if profile in available_profiles else None)
            self.profile_combo.set_sensitive(bool(available_profiles))
            self.profile_note.set_text("" if available_profiles else tr_legacy("Power profiles unavailable on this system.\n此系统未提供电源模式服务。"))

    def apply_brightness(self, state):
        if self.brightness_busy or "brightness" in self.scale_timers or "brightness" in self.dragging_scales:
            return
        if self.brightness_combo.get_property("popup-shown"):
            return
        selected = self.brightness_combo.get_active_id()
        self.brightness_devices = {device["id"]: device for device in state.get("devices", [])}
        rows = [(identifier, device["label"]) for identifier, device in self.brightness_devices.items()]
        with guarded(self, "updating_scales"):
            set_combo_choices(self.brightness_combo, rows, preferred=selected)
            self.brightness_combo.set_sensitive(bool(self.brightness_devices))
        self.show_brightness(state.get("reason", ""))

    def show_brightness(self, reason=""):
        device = self.brightness_devices.get(self.brightness_combo.get_active_id(), {})
        available = device.get("available", False) and device.get("percent") is not None
        self.scales["brightness"].set_sensitive(available)
        with guarded(self, "updating_scales"):
            if available:
                self.scales["brightness"].set_value(device["percent"])
                self.scale_values["brightness"].set_text(f'{device["percent"]:g}%')
            else:
                self.scale_values["brightness"].set_text("—")
        self.backlight_note.set_text(
            (tr_legacy("DDC/CI · Monitor brightness / 显示器硬件亮度") if device.get("backend") == "ddc" else "")
            if available else (device.get("reason") or reason or tr_legacy("No brightness device · 未检测到可调亮度设备")))
        self.brightness_summary.set_text(device.get("label", tr_legacy("无可调亮度设备 · Unavailable")) if available
                                         else tr_legacy("亮度不可用 · 在更多控制中查看原因"))
        self.brightness_summary.set_tooltip_text(self.backlight_note.get_text())

    def brightness_selected(self, _combo):
        if self.updating_scales:
            return
        source = self.scale_timers.pop("brightness", None)
        if source:
            GLib.source_remove(source)
            self.pending.discard(source)
        self.show_brightness()

    def set_brightness(self, value):
        identifier = self.brightness_combo.get_active_id()
        if not identifier:
            return
        self.brightness_target = (identifier, value)
        if not self.brightness_busy:
            self.write_brightness()

    def write_brightness(self):
        identifier, value = self.brightness_target
        self.brightness_target = None
        self.brightness_busy = True
        self.brightness_combo.set_sensitive(False)
        self.backlight_note.set_text(tr_legacy("Applying brightness… · 正在调整硬件亮度…"))

        def done(device):
            self.brightness_busy = False
            if isinstance(device, dict):
                self.brightness_devices[identifier] = device
            if self.brightness_target:
                self.write_brightness()
                return
            self.brightness_combo.set_sensitive(True)
            if "brightness" not in self.scale_timers and "brightness" not in self.dragging_scales:
                self.show_brightness()

        def failed(error):
            self.brightness_busy = False
            self.brightness_target = None
            self.brightness_combo.set_sensitive(True)
            self.backlight_note.set_text(error)
            self.feedback(error, True)
        import brightness
        self.work(lambda: brightness.set_percent(identifier, value), done, failed, commit=True)

    def toggle_wifi(self):
        enable = self.state.get("wifi") != "enabled"
        if enable:
            import network_backend
            self.action(lambda: network_backend.set_wifi_radio(True))
        else:
            self.action(["nmcli", "radio", "wifi", "off"])

    def toggle_bluetooth(self):
        adapter = self.state.get("bluetooth") or {}
        if adapter.get("path"):
            self.action(lambda: bluetooth_backend.set_power(adapter["path"], not bool(adapter.get("powered"))))
        elif adapter.get("soft_blocked") and not adapter.get("hard_blocked"):
            self.action(bluetooth_backend.enable_bluetooth)
        else:
            self.refresh_control()

    def toggle_dnd(self):
        self.action(["swaync-client", "--skip-wait", "-d"])

    def toggle_idle(self):
        self.action([DESKTOP, "idle-toggle"])

    def scale_drag_start(self, _scale, _event, key):
        self.dragging_scales.add(key)
        return False

    def scale_drag_end(self, _scale, _event, key):
        was_dragging = key in self.dragging_scales
        self.dragging_scales.discard(key)
        if key == "brightness" and was_dragging:
            self.scale_changed(_scale, key)
        return False

    def scale_changed(self, scale, key):
        if self.updating_scales:
            return
        value = round(scale.get_value())
        self.scale_values[key].set_text(f"{value}%")
        old = self.scale_timers.pop(key, None)
        if old:
            GLib.source_remove(old)
            self.pending.discard(old)

        def apply():
            source = self.scale_timers.pop(key, None)
            self.pending.discard(source)
            if not getattr(self, "alive", True):
                return GLib.SOURCE_REMOVE
            if key == "brightness":
                if key not in self.dragging_scales:
                    self.set_brightness(value)
            else:
                if key == "volume":
                    import performance_backend as perf_backend
                    overamp = perf_backend.read_audio_overamp()
                    max_pct = int(overamp["max_percent"])
                    limit = f"{overamp['limit']:.1f}"
                    clamped = max(0, min(value, max_pct))
                    command = ["wpctl", "set-volume", "-l", limit, "@DEFAULT_AUDIO_SINK@", f"{clamped}%"]
                else:
                    clamped = max(0, min(value, 100))
                    command = ["wpctl", "set-volume", "-l", "1.0", "@DEFAULT_AUDIO_SOURCE@", f"{clamped}%"]
                self.action(command)
            return GLib.SOURCE_REMOVE
        source = GLib.timeout_add(180, apply)
        self.scale_timers[key] = source
        self.pending.add(source)

    def profile_changed(self, combo):
        if not self.updating_scales and combo.get_active_id():
            self.action(["powerprofilesctl", "set", combo.get_active_id()])
