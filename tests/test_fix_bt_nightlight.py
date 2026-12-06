"""Isolated regression tests for Bug 2 (Bluetooth rfkill) and Bug 3 (Night Light toggle stuck ON).

All tests run strictly against temporary directories and mocks — zero host rfkill,
BlueZ, Wi-Fi, or wlsunset mutations.
"""
from __future__ import annotations

import os
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest.mock import MagicMock, patch

os.environ.setdefault("NO_AT_BRIDGE", "1")

ROOT = Path(__file__).resolve().parents[1]
SHELL = ROOT / "niri/shell"
if str(SHELL) not in sys.path:
    sys.path.insert(0, str(SHELL))

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk

import bluetooth_backend
import display_controls
import i18n
import network_backend
import night_light
import panel_bluetooth
import panel_quick
import panel_support
import quick_controls


class _VariantBox:
    def __init__(self, value):
        self._value = value

    def unpack(self):
        return self._value


class _QueuePanel:
    """Minimal synchronous/queued panel host compatible with GTK pages."""

    def __init__(self) -> None:
        self.alive = True
        self.mode = "control"
        self.panel_width = 1200
        self.pending: set[int] = set()
        self.jobs: list[tuple] = []
        self.feedbacks: list[tuple[str, bool]] = []
        self.actions: list[object] = []
        self.selected_tabs: list[str] = []
        self.aux_tiles: dict = {}
        self.tiles: dict = {}
        self.tile_groups: dict = {}
        self.updating_tiles = False
        self._signals: dict[int, object] = {}
        self._next_hid = 1

    def connect(self, _sig: str, cb):
        hid = self._next_hid
        self._next_hid += 1
        self._signals[hid] = cb
        return hid

    def handler_is_connected(self, hid: int) -> bool:
        return hid in self._signals

    def disconnect(self, hid: int) -> None:
        self._signals.pop(hid, None)

    def work(self, task, done=None, error=None, *, commit: bool = False):
        self.jobs.append((task, done, error, commit))

    def run_latest(self) -> None:
        task, done, error, _commit = self.jobs.pop()
        try:
            res = task()
        except Exception as exc:
            if error:
                error(str(exc))
            return
        if done:
            done(res)

    def drain(self) -> None:
        while self.jobs:
            task, done, error, _commit = self.jobs.pop(0)
            try:
                res = task()
            except Exception as exc:
                if error:
                    error(str(exc))
                continue
            if done:
                done(res)

    def feedback(self, msg: str, err: bool = False) -> None:
        self.feedbacks.append((str(msg), bool(err)))

    def action(self, cmd) -> None:
        self.actions.append(cmd)

    def select_control_tab(self, name: str, **_kw) -> None:
        self.selected_tabs.append(name)


def _write_sys_rfkill(root: Path, idx: int, *, name: str, rtype: str, soft: int, hard: int) -> None:
    d = root / f"rfkill{idx}"
    d.mkdir(parents=True, exist_ok=True)
    (d / "name").write_text(f"{name}\n", encoding="utf-8")
    (d / "type").write_text(f"{rtype}\n", encoding="utf-8")
    (d / "soft").write_text(f"{soft}\n", encoding="utf-8")
    (d / "hard").write_text(f"{hard}\n", encoding="utf-8")


class TestBluetoothRfkillBackend(unittest.TestCase):
    def setUp(self):
        i18n.set_language("zh_CN")
        self.addCleanup(i18n.set_language, None)

    def test_read_rfkill_state_sysfs_ignores_wifi_and_includes_platform_bt(self):
        with tempfile.TemporaryDirectory(prefix="selandia-rfkill-") as td:
            root = Path(td)
            _write_sys_rfkill(root, 0, name="hci0", rtype="bluetooth", soft=1, hard=0)
            _write_sys_rfkill(root, 1, name="phy0", rtype="wlan", soft=1, hard=1)
            st = bluetooth_backend.read_rfkill_state(adapter_name="hci0", sys_root=root)
            self.assertTrue(st["present"])
            self.assertTrue(st["soft_blocked"])
            self.assertFalse(st["hard_blocked"])
            self.assertTrue(st["blocked"])
            self.assertEqual([e["name"] for e in st["entries"]], ["hci0"])

            # Multi-HCI isolation: hci1 hard-block must not bleed into hci0,
            # while non-hci platform bluetooth kill switch DOES apply to hci0.
            _write_sys_rfkill(root, 0, name="hci0", rtype="bluetooth", soft=0, hard=0)
            _write_sys_rfkill(root, 2, name="hci1", rtype="bluetooth", soft=1, hard=1)
            st0 = bluetooth_backend.read_rfkill_state(adapter_name="hci0", sys_root=root)
            self.assertFalse(st0["blocked"])
            _write_sys_rfkill(root, 3, name="tpacpi_bluetooth_sw", rtype="bluetooth", soft=1, hard=0)
            st0_plat = bluetooth_backend.read_rfkill_state(adapter_name="hci0", sys_root=root)
            self.assertTrue(st0_plat["soft_blocked"])
            self.assertFalse(st0_plat["hard_blocked"])

    def test_read_rfkill_cli_fallback_parses_only_bluetooth(self):
        sample = (
            "0: hci0: Bluetooth\n"
            "\tSoft blocked: yes\n"
            "\tHard blocked: no\n"
            "1: phy0: Wireless LAN\n"
            "\tSoft blocked: yes\n"
            "\tHard blocked: yes\n"
        )
        with tempfile.TemporaryDirectory(prefix="selandia-empty-rf-") as td:
            empty_root = Path(td) / "missing"
            proc = MagicMock(returncode=0, stdout=sample, stderr="")
            with patch.object(bluetooth_backend, "_SYS_RFKILL", empty_root), \
                 patch.object(bluetooth_backend.shutil, "which", return_value="/usr/bin/rfkill"), \
                 patch.object(bluetooth_backend.subprocess, "run", return_value=proc) as run_mock:
                st = bluetooth_backend.read_rfkill_state()
            run_mock.assert_called_once()
            self.assertEqual(run_mock.call_args.args[0], ["rfkill", "list", "bluetooth"])
            self.assertTrue(st["soft_blocked"])
            self.assertFalse(st["hard_blocked"])

    def test_unblock_dev_rfkill_fallback_writes_bluetooth_only_uapi_event(self):
        with tempfile.TemporaryDirectory(prefix="selandia-devrf-") as td:
            fake_dev = Path(td) / "rfkill"
            fake_dev.write_bytes(b"")
            sys_root = Path(td) / "sys"
            _write_sys_rfkill(sys_root, 0, name="hci0", rtype="bluetooth", soft=1, hard=0)
            with patch.object(bluetooth_backend.shutil, "which", return_value=None):
                bluetooth_backend.unblock_bluetooth_rfkill(sys_root=sys_root, dev_path=fake_dev)
            raw = fake_dev.read_bytes()
            self.assertEqual(len(raw), 8)
            idx, rtype, op, soft, hard = struct.unpack("=IBBBB", raw)
            self.assertEqual((idx, rtype, op, soft, hard), (0, 2, 3, 0, 0))

    def test_set_power_rejects_invalid_path_before_rfkill(self):
        with patch.object(bluetooth_backend, "read_rfkill_state", side_effect=AssertionError("must validate first")), \
             patch.object(bluetooth_backend, "unblock_bluetooth_rfkill", side_effect=AssertionError("must validate first")):
            with self.assertRaises(ValueError):
                bluetooth_backend.set_power("/org/freedesktop/DBus", True)

    def test_set_power_hard_blocked_fails_fast_without_unblock_or_dbus(self):
        fake_bus = MagicMock()
        rf_hard = {"present": True, "soft_blocked": False, "hard_blocked": True, "blocked": True, "entries": []}
        with patch.object(bluetooth_backend, "_bus", return_value=fake_bus), \
             patch.object(bluetooth_backend, "read_rfkill_state", return_value=rf_hard), \
             patch.object(bluetooth_backend, "unblock_bluetooth_rfkill") as unblock_mock:
            with self.assertRaisesRegex(RuntimeError, "硬件开关锁定"):
                bluetooth_backend.set_power("/org/bluez/hci0", True)
        unblock_mock.assert_not_called()
        fake_bus.call_sync.assert_not_called()

    def test_set_power_soft_blocked_unblocks_only_bluetooth_waits_retries_0x03_and_verifies(self):
        with tempfile.TemporaryDirectory(prefix="selandia-bt-rf-") as td:
            sys_root = Path(td) / "sys"
            _write_sys_rfkill(sys_root, 0, name="hci0", rtype="bluetooth", soft=1, hard=0)
            _write_sys_rfkill(sys_root, 1, name="phy0", rtype="wlan", soft=1, hard=0)

            rfkill_cmds: list[list[str]] = []
            state = {"powered": False, "power_state": "off-blocked", "set_attempts": 0, "get_polls": 0}

            def fake_run(argv, **_kw):
                rfkill_cmds.append(list(argv))
                self.assertEqual(argv, ["rfkill", "unblock", "bluetooth"])
                # Unblock ONLY bluetooth; Wi-Fi MUST remain soft=1.
                (sys_root / "rfkill0/soft").write_text("0\n", encoding="utf-8")
                return MagicMock(returncode=0, stdout="", stderr="")

            def fake_call_sync(_dest, path, iface, method, params, *_rest):
                if iface == "org.freedesktop.DBus.Properties" and method == "GetAll":
                    state["get_polls"] += 1
                    # Simulate Intel BE200 staying off-blocked for one poll after unblock.
                    if state["get_polls"] == 1:
                        return _VariantBox(({"Powered": False, "PowerState": "off-blocked"},))
                    return _VariantBox(({"Powered": state["powered"], "PowerState": state["power_state"]},))
                if iface == "org.freedesktop.DBus.Properties" and method == "Set":
                    _if, prop, val = params.unpack()
                    self.assertEqual(prop, "Powered")
                    self.assertTrue(val)
                    state["set_attempts"] += 1
                    if state["set_attempts"] == 1:
                        raise GLib.Error("GDBus.Error:org.bluez.Error.Failed: Failed to set mode: Failed (0x03)")
                    state["powered"] = True
                    state["power_state"] = "on"
                    return _VariantBox(())
                raise AssertionError(f"Unexpected D-Bus call: {iface}.{method} on {path}")

            fake_bus = MagicMock()
            fake_bus.call_sync.side_effect = fake_call_sync

            with patch.dict(os.environ, {"XDG_STATE_HOME": td}, clear=False), \
                 patch.object(bluetooth_backend, "_SYS_RFKILL", sys_root), \
                 patch.object(bluetooth_backend, "_bus", return_value=fake_bus), \
                 patch.object(bluetooth_backend.shutil, "which", side_effect=lambda b: "/usr/bin/rfkill" if b == "rfkill" else None), \
                 patch.object(bluetooth_backend.subprocess, "run", side_effect=fake_run), \
                 patch.object(bluetooth_backend.time, "sleep"):
                bluetooth_backend.set_power("/org/bluez/hci0", True)

            self.assertEqual(rfkill_cmds, [["rfkill", "unblock", "bluetooth"]])
            self.assertEqual(state["set_attempts"], 2)
            self.assertTrue(state["powered"])
            # Wi-Fi remained completely untouched (soft=1).
            self.assertEqual((sys_root / "rfkill1/soft").read_text(encoding="utf-8").strip(), "1")

    def test_set_power_fails_when_powered_stays_false_after_set(self):
        rf_clear = {"present": True, "soft_blocked": False, "hard_blocked": False, "blocked": False, "entries": []}

        def fake_call_sync(_dest, _path, _iface, method, *_rest):
            if method == "Set":
                return _VariantBox(())
            if method == "GetAll":
                return _VariantBox(({"Powered": False, "PowerState": "off"},))
            raise AssertionError(method)

        fake_bus = MagicMock()
        fake_bus.call_sync.side_effect = fake_call_sync
        with patch.object(bluetooth_backend, "_bus", return_value=fake_bus), \
             patch.object(bluetooth_backend, "read_rfkill_state", return_value=rf_clear), \
             patch.object(bluetooth_backend, "_VERIFY_WAIT_SECONDS", 0.0), \
             patch.object(bluetooth_backend.time, "sleep"):
            with self.assertRaisesRegex(RuntimeError, "未能成功开启电源"):
                bluetooth_backend.set_power("/org/bluez/hci0", True)

    def test_set_power_syncs_airplane_mode_without_breaking_wifi_off_contract(self):
        rf_clear = {"present": True, "soft_blocked": False, "hard_blocked": False, "blocked": False, "entries": []}
        powered_now = {"val": False}

        def fake_call_sync(_dest, _path, _iface, method, params, *_rest):
            if method == "Set":
                powered_now["val"] = bool(params.unpack()[2])
                return _VariantBox(())
            if method == "GetAll":
                return _VariantBox(({"Powered": powered_now["val"], "PowerState": "on" if powered_now["val"] else "off"},))
            raise AssertionError(method)

        fake_bus = MagicMock()
        fake_bus.call_sync.side_effect = fake_call_sync
        with tempfile.TemporaryDirectory(prefix="selandia-air-bt-") as td:
            with patch.dict(os.environ, {"XDG_STATE_HOME": td}, clear=False), \
                 patch.object(bluetooth_backend, "_bus", return_value=fake_bus), \
                 patch.object(bluetooth_backend, "read_rfkill_state", return_value=rf_clear), \
                 patch.object(network_backend, "_probe_radio", return_value="disabled"):
                network_backend.save_airplane_state({
                    "enabled": True, "prev_wifi": True, "prev_wwan": False, "prev_bluetooth": False,
                })
                bluetooth_backend.set_power("/org/bluez/hci0", True)
                st_on = network_backend.load_airplane_state()
                self.assertTrue(st_on["enabled"])
                self.assertTrue(st_on["prev_wifi"])
                self.assertTrue(st_on["prev_bluetooth"])

                bluetooth_backend.set_power("/org/bluez/hci0", False)
                st_off = network_backend.load_airplane_state()
                self.assertTrue(st_off["enabled"])
                self.assertFalse(st_off["prev_bluetooth"])

    def test_network_backend_set_bluetooth_power_does_not_mask_dbus_failure(self):
        rf_soft = {"present": True, "soft_blocked": True, "hard_blocked": False, "blocked": True, "entries": []}
        with patch.object(bluetooth_backend, "read_rfkill_state", return_value=rf_soft), \
             patch.object(network_backend, "_read_bluetooth_adapter", return_value={"path": "/org/bluez/hci0", "powered": False}), \
             patch.object(bluetooth_backend, "set_power", side_effect=RuntimeError("Failed (0x03)")):
            self.assertFalse(network_backend._set_bluetooth_power(True))

    def test_read_state_exposes_rfkill_and_off_blocked_metadata(self):
        objects = {
            "/org/bluez/hci0": {
                "org.bluez.Adapter1": {
                    "Alias": "arch-host",
                    "Powered": False,
                    "PowerState": "off-blocked",
                }
            }
        }
        fake_bus = MagicMock()
        fake_bus.call_sync.return_value = _VariantBox((objects,))
        with tempfile.TemporaryDirectory(prefix="selandia-rs-") as td:
            sys_root = Path(td)
            _write_sys_rfkill(sys_root, 0, name="hci0", rtype="bluetooth", soft=1, hard=0)
            with patch.object(bluetooth_backend, "_SYS_RFKILL", sys_root), \
                 patch.object(bluetooth_backend, "_bus", return_value=fake_bus):
                st = bluetooth_backend.read_state()
        self.assertTrue(st["available"])
        self.assertTrue(st["adapter"]["soft_blocked"])
        self.assertFalse(st["adapter"]["hard_blocked"])
        self.assertEqual(st["adapter"]["power_state"], "off-blocked")
        self.assertTrue(st["rfkill"]["soft_blocked"])


class TestBluetoothPanelAndQuickUI(unittest.TestCase):
    def setUp(self):
        i18n.set_language("zh_CN")
        self.addCleanup(i18n.set_language, None)

    def test_bluetooth_page_keeps_error_notice_and_rolls_back_switch_on_failure(self):
        panel = _QueuePanel()
        page = panel_bluetooth.BluetoothPage(panel)
        self.addCleanup(page.destroy)

        soft_state = {
            "available": True,
            "error": "",
            "adapter": {
                "path": "/org/bluez/hci0",
                "name": "hci0",
                "powered": False,
                "power_state": "off-blocked",
                "soft_blocked": True,
                "hard_blocked": False,
                "blocked": True,
                "discovering": False,
            },
            "devices": [],
            "rfkill": {"present": True, "soft_blocked": True, "hard_blocked": False, "blocked": True, "entries": []},
        }
        page._render(soft_state)
        self.assertTrue(page.power_switch.get_sensitive())
        self.assertFalse(page.power_switch.get_active())
        self.assertIn("软禁用", page.notice.get_text())

        with patch.object(panel_bluetooth.backend, "set_power", side_effect=RuntimeError("无法开启蓝牙：Failed (0x03)")), \
             patch.object(panel_bluetooth.backend, "read_state", return_value=soft_state):
            page.power_switch.set_active(True)
            panel.drain()

        # Switch rolled back cleanly to OFF AND the error notice survived the follow-up refresh().
        self.assertFalse(page.power_switch.get_active())
        self.assertFalse(page.power_switch.get_state())
        self.assertTrue(page.power_switch.get_sensitive())
        self.assertIn("Failed (0x03)", page.notice.get_text())
        self.assertTrue(page.notice.get_visible())

    def test_bluetooth_page_disables_switch_and_explains_hard_block(self):
        panel = _QueuePanel()
        page = panel_bluetooth.BluetoothPage(panel)
        self.addCleanup(page.destroy)

        hard_state = {
            "available": True,
            "error": "",
            "adapter": {
                "path": "/org/bluez/hci0",
                "powered": False,
                "soft_blocked": False,
                "hard_blocked": True,
                "blocked": True,
                "discovering": False,
            },
            "devices": [],
            "rfkill": {"present": True, "soft_blocked": False, "hard_blocked": True, "blocked": True, "entries": []},
        }
        page._render(hard_state)
        self.assertFalse(page.power_switch.get_sensitive())
        self.assertIn("硬件开关锁定", page.notice.get_text())

    def test_quick_bluetooth_tile_uses_bluetooth_backend_and_handles_soft_block(self):
        class _Host(_QueuePanel, panel_quick.QuickControlsPage):
            def __init__(self):
                super().__init__()
                self.refreshing = False
                self.manual_control_refresh = False
                self.state = {}
                self.updating_scales = False
                self.scale_timers = {}
                self.dragging_scales = set()
                self.brightness_busy = False
                self.brightness_devices = {}

        host = _Host()
        btn = Gtk.ToggleButton()
        lbl = Gtk.Label()
        grp = Gtk.Box()
        self.addCleanup(grp.destroy)
        grp.add(btn)
        grp.add(lbl)
        host.tiles["bluetooth"] = (btn, lbl)
        host.tile_groups["bluetooth"] = grp
        host.state = {
            "bluetooth": {
                "path": "/org/bluez/hci0",
                "name": "arch-host",
                "powered": False,
                "power_state": "off-blocked",
                "soft_blocked": True,
                "hard_blocked": False,
            }
        }
        with patch.object(bluetooth_backend, "set_power") as set_pw:
            host.toggle_bluetooth()
            self.assertEqual(len(host.actions), 1)
            host.actions[0]()
        set_pw.assert_called_once_with("/org/bluez/hci0", True)

        # Detached adapter that is soft-blocked delegates to enable_bluetooth().
        host.actions.clear()
        host.state = {"bluetooth": {"path": None, "powered": False, "soft_blocked": True, "hard_blocked": False}}
        with patch.object(bluetooth_backend, "enable_bluetooth") as enable_bt:
            host.toggle_bluetooth()
            self.assertEqual(len(host.actions), 1)
            host.actions[0]()
        enable_bt.assert_called_once_with()

    def test_panel_support_delegates_bluetooth_state_and_set_bluetooth(self):
        sample = {
            "available": True,
            "error": "",
            "adapter": {
                "path": "/org/bluez/hci0",
                "name": "arch-host",
                "powered": False,
                "power_state": "off-blocked",
                "soft_blocked": True,
                "hard_blocked": False,
            },
            "devices": [],
            "rfkill": {"present": True, "soft_blocked": True, "hard_blocked": False, "blocked": True, "entries": []},
        }
        with patch.object(bluetooth_backend, "read_state", return_value=sample), \
             patch.object(bluetooth_backend, "set_power") as set_pw:
            st = panel_support.bluetooth_state()
            self.assertEqual(st["path"], "/org/bluez/hci0")
            self.assertTrue(st["soft_blocked"])
            self.assertFalse(st["hard_blocked"])
            panel_support.set_bluetooth("/org/bluez/hci0", True)
        set_pw.assert_called_once_with("/org/bluez/hci0", True)

    def test_enable_bluetooth_unblocks_and_waits_for_detached_adapter(self):
        calls = {"unblocked": False, "reads": 0}

        def fake_rf(*, adapter_name=None, sys_root=None):
            return {
                "present": True,
                "soft_blocked": not calls["unblocked"],
                "hard_blocked": False,
                "blocked": not calls["unblocked"],
                "entries": [],
            }

        def fake_unblock(**_kw):
            calls["unblocked"] = True

        def fake_read_state():
            calls["reads"] += 1
            if calls["reads"] < 2:
                return {"available": False, "error": "", "adapter": None, "devices": [], "rfkill": fake_rf()}
            return {
                "available": True,
                "error": "",
                "adapter": {"path": "/org/bluez/hci0", "powered": False},
                "devices": [],
                "rfkill": fake_rf(),
            }

        with patch.object(bluetooth_backend, "read_rfkill_state", side_effect=fake_rf), \
             patch.object(bluetooth_backend, "unblock_bluetooth_rfkill", side_effect=fake_unblock), \
             patch.object(bluetooth_backend, "read_state", side_effect=fake_read_state), \
             patch.object(bluetooth_backend, "set_power") as set_pw, \
             patch.object(bluetooth_backend.time, "sleep"):
            path = bluetooth_backend.enable_bluetooth()
        self.assertEqual(path, "/org/bluez/hci0")
        self.assertTrue(calls["unblocked"])
        set_pw.assert_called_once_with("/org/bluez/hci0", True)

    def test_unblock_falls_back_to_dev_rfkill_when_cli_fails(self):
        with tempfile.TemporaryDirectory(prefix="selandia-rf-fb-") as td:
            fake_dev = Path(td) / "rfkill"
            fake_dev.write_bytes(b"")
            sys_root = Path(td) / "sys"
            _write_sys_rfkill(sys_root, 0, name="hci0", rtype="bluetooth", soft=1, hard=0)
            failed_cli = MagicMock(returncode=1, stdout="", stderr="rfkill failed")
            with patch.object(bluetooth_backend.shutil, "which", return_value="/usr/bin/rfkill"), \
                 patch.object(bluetooth_backend.subprocess, "run", return_value=failed_cli):
                bluetooth_backend.unblock_bluetooth_rfkill(sys_root=sys_root, dev_path=fake_dev)
            self.assertEqual(struct.unpack("=IBBBB", fake_dev.read_bytes()), (0, 2, 3, 0, 0))

    def test_quick_apply_control_bluetooth_labels_for_soft_and_hard_block(self):
        class _TileHost(_QueuePanel, panel_quick.QuickControlsPage):
            def __init__(self):
                super().__init__()
                self.refreshing = False
                self.manual_control_refresh = False
                self.state = {}
                self.updating_scales = False
                self.scale_timers = {}
                self.dragging_scales = set()
                self.brightness_busy = False
                self.brightness_devices = {}
                self.scales = {}
                self.scale_values = {}
                self.mute_buttons = {}
                for k in ("wifi", "bluetooth", "dnd", "idle"):
                    b = Gtk.ToggleButton()
                    l = Gtk.Label()
                    g = Gtk.Box()
                    g.add(b)
                    g.add(l)
                    self.tiles[k] = (b, l)
                    self.tile_groups[k] = g
                self.notification_button = Gtk.Button()
                nb = Gtk.Box()
                nb.add(Gtk.Label(label="通知"))
                self.notification_button.add(nb)
                for k in ("volume", "microphone", "brightness"):
                    self.scales[k] = Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, 0, 100, 1)
                    self.scale_values[k] = Gtk.Label()
                    self.mute_buttons[k] = Gtk.Button()
                self.brightness_combo = Gtk.ComboBoxText()
                self.backlight_note = Gtk.Label()
                self.brightness_summary = Gtk.Label()
                self.profile_combo = Gtk.ComboBoxText()
                self.profile_note = Gtk.Label()

        host = _TileHost()
        for grp in host.tile_groups.values():
            self.addCleanup(grp.destroy)
        self.addCleanup(host.notification_button.destroy)
        for w in (*host.scales.values(), *host.scale_values.values(), *host.mute_buttons.values(),
                  host.brightness_combo, host.backlight_note, host.brightness_summary,
                  host.profile_combo, host.profile_note):
            self.addCleanup(w.destroy)
        # Soft-blocked: MUST remain clickable so user can unblock & enable.
        host.apply_control({
            "bluetooth": {"path": "/org/bluez/hci0", "powered": False, "soft_blocked": True, "hard_blocked": False},
            "volume_max": 100,
        })
        self.assertTrue(host.tiles["bluetooth"][0].get_sensitive())
        self.assertFalse(host.tiles["bluetooth"][0].get_active())
        self.assertEqual(host.tiles["bluetooth"][1].get_text(), "已软禁用")

        # Hard-blocked: disabled with clear localized state.
        host.apply_control({
            "bluetooth": {"path": "/org/bluez/hci0", "powered": False, "soft_blocked": False, "hard_blocked": True},
            "volume_max": 100,
        })
        self.assertFalse(host.tiles["bluetooth"][0].get_sensitive())
        self.assertFalse(host.tiles["bluetooth"][0].get_active())
        self.assertEqual(host.tiles["bluetooth"][1].get_text(), "硬件已锁定")

        # No adapter: disabled with clear label.
        host.apply_control({"bluetooth": None, "volume_max": 100})
        self.assertFalse(host.tiles["bluetooth"][0].get_sensitive())
        self.assertEqual(host.tiles["bluetooth"][1].get_text(), "无适配器")


class TestNightLightToggleFlow(unittest.TestCase):
    def setUp(self):
        i18n.set_language("zh_CN")
        self.addCleanup(i18n.set_language, None)

    def _make_display_view(self, state_dir: str, *, initial_cfg: dict | None = None, backend_name: str | None = "wlsunset"):
        panel = _QueuePanel()
        if initial_cfg is not None:
            night_light.save_settings(initial_cfg)
        with patch.object(display_controls.night_light, "detect_backend", return_value=backend_name):
            view = display_controls.DisplaySettings(panel)
        self.addCleanup(view.destroy)
        # Drop the initial output-refresh job so only night-light jobs remain.
        panel.jobs.clear()
        return panel, view

    def test_display_night_light_switch_toggles_on_off_on_without_sticking_on(self):
        with tempfile.TemporaryDirectory(prefix="selandia-nl-") as td:
            with patch.dict(os.environ, {"XDG_STATE_HOME": td}, clear=False):
                init = {"enabled": False, "kelvin": 4200, "schedule": False, "start_hour": 22, "end_hour": 6}
                panel, view = self._make_display_view(td, initial_cfg=init)

                # Attach a fake overview aux tile to verify cross-tab synchronization too.
                ov_btn = Gtk.ToggleButton()
                ov_lbl = Gtk.Label(label="已关闭")
                ov_grp = Gtk.Box()
                self.addCleanup(ov_grp.destroy)
                panel.aux_tiles["nightlight"] = (ov_btn, ov_lbl, ov_grp)

                self.assertFalse(view.nl_switch.get_active())
                self.assertFalse(view.nl_switch.get_state())

                fake_proc = MagicMock()
                fake_proc.poll.return_value = None

                with patch.object(night_light, "detect_backend", return_value="wlsunset"), \
                     patch.object(night_light, "_stop_gamma") as stop_mock, \
                     patch.object(night_light.subprocess, "Popen", return_value=fake_proc) as popen_mock:
                    # 1. OFF -> ON
                    view.nl_switch.set_active(True)
                    panel.drain()
                    self.assertTrue(view.nl_switch.get_active())
                    self.assertTrue(view.nl_switch.get_state())
                    self.assertTrue(view.nl_switch.get_sensitive())
                    self.assertFalse(view._nl_guard)
                    self.assertTrue(night_light.load_settings()["enabled"])
                    self.assertEqual(night_light.load_settings()["start_hour"], 22)
                    self.assertEqual(night_light.load_settings()["end_hour"], 6)
                    self.assertEqual(popen_mock.call_count, 1)
                    self.assertTrue(ov_btn.get_active())
                    self.assertEqual(ov_lbl.get_text(), "4200K")

                    # 2. ON -> OFF (exact user bug: apply_gamma returns (False, "硬件色温夜览已关闭"))
                    view.nl_switch.set_active(False)
                    panel.drain()
                    self.assertFalse(view.nl_switch.get_active())
                    self.assertFalse(view.nl_switch.get_state())
                    self.assertTrue(view.nl_switch.get_sensitive())
                    self.assertFalse(view._nl_guard)
                    self.assertFalse(night_light.load_settings()["enabled"])
                    self.assertEqual(stop_mock.call_count, 2)
                    self.assertEqual(popen_mock.call_count, 1)
                    self.assertIn("已关闭", view.nl_status.get_text())
                    self.assertFalse(ov_btn.get_active())
                    self.assertEqual(ov_lbl.get_text(), "已关闭")

                    # 3. OFF -> ON again (re-entrant guard must not swallow subsequent user clicks)
                    view.nl_switch.set_active(True)
                    panel.drain()
                    self.assertTrue(view.nl_switch.get_active())
                    self.assertTrue(view.nl_switch.get_state())
                    self.assertTrue(night_light.load_settings()["enabled"])
                    self.assertEqual(popen_mock.call_count, 2)

                    # 4. Direct state-set emission ON -> OFF syncs BOTH active and state
                    view.nl_switch.emit("state-set", False)
                    panel.drain()
                    self.assertFalse(view.nl_switch.get_active())
                    self.assertFalse(view.nl_switch.get_state())
                    self.assertFalse(night_light.load_settings()["enabled"])

    def test_display_night_light_rolls_back_switch_and_disk_when_enable_fails(self):
        with tempfile.TemporaryDirectory(prefix="selandia-nl-fail-") as td:
            with patch.dict(os.environ, {"XDG_STATE_HOME": td}, clear=False):
                panel, view = self._make_display_view(td, backend_name=None)
                with patch.object(night_light, "detect_backend", return_value=None), \
                     patch.object(night_light, "_stop_gamma"):
                    view.nl_switch.set_active(True)
                    panel.drain()
                self.assertFalse(view.nl_switch.get_active())
                self.assertFalse(view.nl_switch.get_state())
                self.assertFalse(night_light.load_settings()["enabled"])
                self.assertIn("wlsunset", view.nl_status.get_text())

    def test_display_night_light_rolls_back_on_save_exception(self):
        with tempfile.TemporaryDirectory(prefix="selandia-nl-err-") as td:
            with patch.dict(os.environ, {"XDG_STATE_HOME": td}, clear=False):
                panel, view = self._make_display_view(td, initial_cfg={"enabled": True, "kelvin": 4200, "schedule": False})
                self.assertTrue(view.nl_switch.get_state())
                with patch.object(night_light, "save_settings", side_effect=OSError("disk full")):
                    view.nl_switch.set_active(False)
                    panel.drain()
                self.assertTrue(view.nl_switch.get_active())
                self.assertTrue(view.nl_switch.get_state())
                self.assertIn("disk full", view.nl_status.get_text())

    def test_quick_controls_night_light_toggle_on_off_and_rollback_on_failure(self):
        with tempfile.TemporaryDirectory(prefix="selandia-nl-qc-") as td:
            with patch.dict(os.environ, {"XDG_STATE_HOME": td}, clear=False):
                panel = _QueuePanel()
                toggle_nl, _gm, _mic, _air = quick_controls._make_aux_handlers(panel)
                btn = Gtk.ToggleButton()
                lbl = Gtk.Label(label="已关闭")
                grp = Gtk.Box()
                self.addCleanup(grp.destroy)
                tile_ref = (btn, lbl, grp)

                fake_proc = MagicMock()
                fake_proc.poll.return_value = None
                with patch.object(night_light, "detect_backend", return_value="wlsunset"), \
                     patch.object(night_light, "_stop_gamma"), \
                     patch.object(night_light.subprocess, "Popen", return_value=fake_proc):
                    toggle_nl(True, lbl, tile_ref)
                    panel.drain()
                    self.assertTrue(btn.get_active())
                    self.assertTrue(grp.get_style_context().has_class("active"))
                    self.assertEqual(lbl.get_text(), "4200K")
                    self.assertTrue(night_light.load_settings()["enabled"])

                    toggle_nl(False, lbl, tile_ref)
                    panel.drain()
                    self.assertFalse(btn.get_active())
                    self.assertFalse(grp.get_style_context().has_class("active"))
                    self.assertEqual(lbl.get_text(), "已关闭")
                    self.assertFalse(night_light.load_settings()["enabled"])
                    self.assertFalse(panel.feedbacks[-1][1])

                # Immediate daemon crash rolls back persisted enabled=False so periodic refresh won't stick ON.
                crashed_proc = MagicMock()
                crashed_proc.poll.return_value = 1
                with patch.object(night_light, "detect_backend", return_value="wlsunset"), \
                     patch.object(night_light, "_stop_gamma"), \
                     patch.object(night_light.subprocess, "Popen", return_value=crashed_proc):
                    toggle_nl(True, lbl, tile_ref)
                    panel.drain()
                self.assertFalse(btn.get_active())
                self.assertFalse(night_light.load_settings()["enabled"])
                self.assertTrue(panel.feedbacks[-1][1])

    def test_stop_gamma_scopes_pkill_to_current_user_and_waits_for_exit(self):
        uid = str(os.getuid())
        pkill_calls: list[list[str]] = []

        def fake_run(argv, **_kw):
            pkill_calls.append(list(argv))
            return MagicMock(returncode=0 if argv[-1] == "wlsunset" else 1)

        with patch.object(night_light.shutil, "which", return_value="/usr/bin/pkill"), \
             patch.object(night_light.subprocess, "run", side_effect=fake_run), \
             patch.object(night_light, "is_gamma_running", side_effect=["wlsunset", None]) as running_mock, \
             patch.object(night_light.time, "sleep") as sleep_mock:
            night_light._stop_gamma()
        self.assertEqual(pkill_calls[0], ["pkill", "-u", uid, "-x", "wlsunset"])
        self.assertEqual(running_mock.call_count, 2)
        sleep_mock.assert_called_once()


if __name__ == "__main__":
    unittest.main()
