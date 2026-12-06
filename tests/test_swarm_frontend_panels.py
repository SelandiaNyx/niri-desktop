"""Comprehensive regression tests for refactored Control Center panels and controls."""
from __future__ import annotations

import ast
import importlib
from pathlib import Path
import re
import sys
import threading
import types
import unittest
from unittest.mock import patch

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk

ROOT = Path(__file__).resolve().parents[1]
SHELL_DIR = ROOT / "niri" / "shell"
if str(SHELL_DIR) not in sys.path:
    sys.path.insert(0, str(SHELL_DIR))

import _panel_configs_diff
import _panel_runtime
import _panel_wallpaper_expr
import bluetooth_controls
import display_controls
import language_controls
import media_controls
import panel_ai
import panel_appearance
import panel_audio
import panel_backup
import panel_bluetooth
import panel_configs
import panel_gaming
import panel_logs
import panel_network
import panel_packages
import panel_performance
import panel_preferences
import panel_quick
import panel_remote
import panel_security
import panel_services
import panel_storage
import panel_system
import panel_virtualization
import quick_controls
import steam_workshop as sw
import wallpaper_filters_ui
import wallpaper_inspector_ui
import wallpaper_settings_ui
import wallpaper_workshop_ui


class _QueuePanel:
    """Isolated fake Panel that records background tasks for deterministic out-of-order replay."""

    def __init__(self, *, stringify_errors: bool = True) -> None:
        self.alive = True
        self.panel_width = 1200
        self.available_height = 800
        self.pending: set[int] = set()
        self.jobs: list[dict] = []
        self.messages: list[tuple[str, bool]] = []
        self.launched: list[list[str]] = []
        self.selected_tabs: list[tuple[str, str | None]] = []
        self._signals: dict[int, tuple[str, object]] = {}
        self._next_hid = 1
        self._stringify_errors = stringify_errors
        self._visible_pages = {"quick", "sound", "monitor", "system"}

    def work(self, task, done=None, failed=None, *, commit: bool = False):
        job = {"task": task, "done": done, "failed": failed, "commit": commit}
        self.jobs.append(job)
        return job

    def run_job(self, index: int = -1):
        job = self.jobs.pop(index)
        try:
            res = job["task"]()
        except Exception as exc:
            if job["failed"]:
                job["failed"](str(exc) if self._stringify_errors else exc)
            return None
        if job["done"]:
            job["done"](res)
        return res

    def feedback(self, text: str, error: bool = False) -> None:
        self.messages.append((str(text), bool(error)))

    def launch(self, cmd) -> None:
        self.launched.append(list(cmd))

    def launch_external(self, cmd) -> None:
        self.launched.append(list(cmd))

    def select_control_tab(self, name: str, subtab: str | None = None) -> None:
        self.selected_tabs.append((name, subtab))

    def open_unit_logs(self, scope: str, unit: str) -> None:
        self.selected_tabs.append(("logs", f"{scope}:{unit}"))

    def page_visible(self, name: str) -> bool:
        return name in self._visible_pages

    def desktop_script(self) -> str:
        return "/usr/bin/true"

    def compact_label(self, text: str = "") -> Gtk.Label:
        lbl = Gtk.Label(label=text, xalign=0)
        lbl.set_line_wrap(True)
        return lbl

    def card(self, parent: Gtk.Box, heading: str | None = None) -> Gtk.Box:
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        if heading:
            box.pack_start(Gtk.Label(label=heading, xalign=0), False, False, 0)
        parent.pack_start(box, False, False, 0)
        return box

    def connect(self, signal: str, callback) -> int:
        hid = self._next_hid
        self._next_hid += 1
        self._signals[hid] = (signal, callback)
        return hid

    def handler_is_connected(self, hid: int) -> bool:
        return hid in self._signals

    def disconnect(self, hid: int) -> None:
        self._signals.pop(hid, None)

    def get_application(self):
        return None


class RuntimePrimitiveTests(unittest.TestCase):
    def test_async_gate_monotonic_and_invalidate(self) -> None:
        gate = _panel_runtime.AsyncGate()
        t1 = gate.next()
        t2 = gate.next()
        self.assertFalse(gate.is_current(t1))
        self.assertTrue(gate.is_current(t2))
        gate.invalidate()
        self.assertFalse(gate.is_current(t2))

    def test_timer_bag_dedup_auto_discard_and_cancel_all(self) -> None:
        pending: set[int] = set()
        bag = _panel_runtime.TimerBag(pending)
        callbacks: dict[int, object] = {}
        removed: list[int] = []
        seq = [100]

        def fake_idle(cb):
            seq[0] += 1
            callbacks[seq[0]] = cb
            return seq[0]

        def fake_timeout(_ms, cb):
            seq[0] += 1
            callbacks[seq[0]] = cb
            return seq[0]

        def fake_remove(sid):
            removed.append(sid)
            callbacks.pop(sid, None)
            return True

        with patch.object(_panel_runtime.GLib, "idle_add", side_effect=fake_idle), \
             patch.object(_panel_runtime.GLib, "timeout_add", side_effect=fake_timeout), \
             patch.object(_panel_runtime.GLib, "source_remove", side_effect=fake_remove):
            s1 = bag.idle("focus", lambda: False)
            s2 = bag.idle("focus", lambda: False)
            self.assertEqual(removed, [s1])
            self.assertEqual(pending, {s2})
            # Firing one-shot auto-discards from both bag and pending
            ret = callbacks[s2]()
            self.assertEqual(ret, GLib.SOURCE_REMOVE)
            self.assertFalse(bag.active("focus"))
            self.assertEqual(pending, set())

            t1 = bag.timeout("poll", 50, lambda: True)
            self.assertEqual(callbacks[t1](), GLib.SOURCE_CONTINUE)
            self.assertTrue(bag.active("poll"))
            bag.cancel_all()
            bag.cancel_all()  # idempotent
            self.assertEqual(removed, [s1, t1])
            self.assertEqual(pending, set())

    def test_guarded_nesting_and_exception_restore(self) -> None:
        obj = types.SimpleNamespace(_guard=False)
        with self.assertRaises(RuntimeError):
            with _panel_runtime.guarded(obj, "_guard"):
                self.assertTrue(obj._guard)
                with _panel_runtime.guarded(obj, "_guard"):
                    self.assertTrue(obj._guard)
                self.assertTrue(obj._guard)
                raise RuntimeError("boom")
        self.assertFalse(obj._guard)

    def test_safe_markup_escapes_pango_metacharacters(self) -> None:
        raw = '<script>&"evil"\'</script>'
        escaped = _panel_runtime.safe_markup(raw)
        self.assertNotIn("<script>", escaped)
        self.assertIn("&lt;script&gt;", escaped)
        self.assertIn("&amp;", escaped)
        self.assertEqual(_panel_runtime.safe_markup(None), "")

    def test_snapshot_changed_and_set_combo_choices_noop(self) -> None:
        target = types.SimpleNamespace()
        self.assertTrue(_panel_runtime.snapshot_changed(target, ("a", 1)))
        self.assertFalse(_panel_runtime.snapshot_changed(target, ("a", 1)))
        self.assertTrue(_panel_runtime.snapshot_changed(target, ("a", 2)))

        combo = Gtk.ComboBoxText()
        self.addCleanup(combo.destroy)
        rows = [("a", "Alpha"), ("b", "Beta")]
        _panel_runtime.set_combo_choices(combo, rows, preferred="b")
        self.assertEqual(combo.get_active_id(), "b")
        with patch.object(combo, "remove_all", side_effect=AssertionError("should not rebuild")):
            _panel_runtime.set_combo_choices(combo, rows, preferred="a")
        self.assertEqual(combo.get_active_id(), "a")

    def test_steam_auth_sentinel_roundtrip(self) -> None:
        def _raise_auth():
            raise sw.SteamAuthRequiredError("expired")

        result = _panel_runtime.run_steam_auth_call(_raise_auth, sw)
        self.assertTrue(_panel_runtime.is_steam_auth_sentinel(result))
        self.assertFalse(_panel_runtime.is_steam_auth_sentinel({"ok": True}))
        with self.assertRaises(ValueError):
            _panel_runtime.run_steam_auth_call(lambda: (_ for _ in ()).throw(ValueError("other")), sw)


class ExtractedHelperTests(unittest.TestCase):
    def test_wallpaper_expr_depth_and_length_bounds(self) -> None:
        deep = "(" * 200 + "a == 1" + ")" * 200
        # Must not raise RecursionError
        self.assertIsInstance(_panel_wallpaper_expr.eval_property_condition(deep, {"a": "1"}), bool)
        self.assertTrue(_panel_wallpaper_expr.eval_property_condition("a.value == 1 && b.value == 2", {"a": "1", "b": "2"}))
        self.assertFalse(_panel_wallpaper_expr.eval_property_condition("a.value == 1 && b.value == 3", {"a": "1", "b": "2"}))
        huge = "a == 1 && " * 600 + "a == 1"
        self.assertIsInstance(_panel_wallpaper_expr.eval_property_condition(huge, {"a": "1"}), bool)

    def test_rgba_from_prop_clamps_and_handles_invalid(self) -> None:
        c = _panel_wallpaper_expr.rgba_from_prop("300 -10 127.5")
        self.assertAlmostEqual(c.red, 1.0)
        self.assertAlmostEqual(c.green, 0.0)
        self.assertAlmostEqual(c.blue, 0.5)
        unit = _panel_wallpaper_expr.rgba_from_prop("0.25 -0.5 0.75")
        self.assertAlmostEqual(unit.red, 0.25)
        self.assertAlmostEqual(unit.green, 0.0)
        self.assertAlmostEqual(unit.blue, 0.75)
        bad = _panel_wallpaper_expr.rgba_from_prop("not-a-color")
        self.assertGreaterEqual(bad.red, 0.0)
        self.assertLessEqual(bad.red, 1.0)

    def test_diff_sheet_batched_tags_and_empty_input(self) -> None:
        sheet = _panel_configs_diff.DiffSheet(
            on_cancel=lambda: None,
            on_validate=lambda: None,
            on_confirm=lambda: None,
            on_reload_disk=lambda: None,
        )
        self.addCleanup(sheet.destroy)
        _panel_configs_diff._apply_line_diff_buffer(sheet.left_buf, [], set(), "−", sheet.left_del_tag)
        self.assertEqual(sheet.left_buf.get_text(sheet.left_buf.get_start_iter(), sheet.left_buf.get_end_iter(), True), "")
        lines = ["ctx0", "old1", "old2", "ctx3", "old4"]
        _panel_configs_diff._apply_line_diff_buffer(sheet.left_buf, lines, {1, 2, 4}, "−", sheet.left_del_tag)
        self.assertFalse(sheet.left_buf.get_iter_at_line(0).has_tag(sheet.left_del_tag))
        self.assertTrue(sheet.left_buf.get_iter_at_line(1).has_tag(sheet.left_del_tag))
        self.assertTrue(sheet.left_buf.get_iter_at_line(2).has_tag(sheet.left_del_tag))
        self.assertFalse(sheet.left_buf.get_iter_at_line(3).has_tag(sheet.left_del_tag))
        self.assertTrue(sheet.left_buf.get_iter_at_line(4).has_tag(sheet.left_del_tag))


class PanelAsyncAndGuardTests(unittest.TestCase):
    def test_logs_inspect_unit_runs_single_targeted_refresh_and_drops_stale(self) -> None:
        panel = _QueuePanel()
        page = panel_logs.LogsPage(panel)
        self.addCleanup(page.destroy)
        page.select_subtab("dmesg")
        panel.jobs.clear()

        seen_calls: list[dict] = []

        def fake_read_logs(**kwargs):
            seen_calls.append(kwargs)
            return [{"level": "info", "time": "12:00", "unit": kwargs["unit"], "message": f"msg-{kwargs['unit']}"}]

        with patch.object(panel_logs.backend, "read_logs", side_effect=fake_read_logs):
            page.inspect_unit("system", "sshd.service")
            # Must NOT spawn 3 refreshes or drop the final unit filter
            self.assertEqual(len(panel.jobs), 1)
            self.assertTrue(page.scope_combo.get_visible())
            self.assertTrue(page.sev_combo.get_visible())
            self.assertTrue(page.unit_entry.get_visible())

            # Trigger a newer refresh before the first finishes; replay old first (wait: replay newer first, then old!)
            page.unit_entry.set_text("niri.service")
            page.refresh()
            self.assertEqual(len(panel.jobs), 2)
            # Newer finishes first
            panel.run_job(1)
            self.assertEqual(page.entries[0]["unit"], "niri.service")
            # Stale finishes second -> suppressed
            panel.run_job(0)
            self.assertEqual(page.entries[0]["unit"], "niri.service")

        # Snapshot diff keeps identical children without rebuilding
        first_children = page.list_card.get_children()
        page._render(list(page.entries))
        self.assertEqual(page.list_card.get_children(), first_children)

    def test_services_subtab_switch_supersedes_stale_read(self) -> None:
        panel = _QueuePanel()
        page = panel_services.ServicesPage(panel)
        self.addCleanup(page.destroy)
        # Initial desktop read is queued at index 0
        self.assertEqual(len(panel.jobs), 1)
        page.select_subtab("user")
        self.assertEqual(len(panel.jobs), 2)

        with patch.object(panel_services.sysd, "list_units", return_value=[
            {"unit": "pipewire.service", "description": "PipeWire", "sub": "running", "enabled": "enabled", "active": "active"}
        ]), patch.object(panel_services.desktop_backend, "service_state", return_value={}):
            # User tab completes first
            panel.run_job(1)
            snap_after_user = getattr(page.card_box, "_selandia_snapshot", None)
            self.assertEqual(snap_after_user[0], "systemd")
            # Stale desktop read finishes later -> ignored
            panel.run_job(0)
            self.assertEqual(getattr(page.card_box, "_selandia_snapshot", None)[0], "systemd")

    def test_bluetooth_snapshot_diff_and_stale_suppression(self) -> None:
        panel = _QueuePanel()
        page = panel_bluetooth.BluetoothPage(panel)
        self.addCleanup(page.destroy)
        s1 = {
            "adapter": {"path": "/org/bluez/hci0", "powered": True, "discovering": False},
            "devices": [{"path": "/d1", "name": "OldHeadset", "address": "AA:BB", "paired": True, "connected": False, "trusted": True}],
        }
        s2 = {
            "adapter": {"path": "/org/bluez/hci0", "powered": True, "discovering": False},
            "devices": [{"path": "/d2", "name": "NewHeadset", "address": "CC:DD", "paired": True, "connected": True, "trusted": True}],
        }
        with patch.object(panel_bluetooth.backend, "read_state", side_effect=[s2, s1]):
            page.refresh()
            page.refresh()
            panel.run_job(1)
            children = page.paired_box.get_children()
            self.assertEqual(len(children), 1)
            # Stale s1 ignored
            panel.run_job(0)
            self.assertEqual(page.paired_box.get_children(), children)
            # Identical s2 render does not destroy/recreate children
            page._render(s2)
            self.assertEqual(page.paired_box.get_children(), children)

    def test_network_pw_focus_tracked_and_cancelled_on_suspend(self) -> None:
        panel = _QueuePanel()
        page = panel_network.NetworkPage(panel)
        self.addCleanup(page.destroy)
        removed: list[int] = []
        with patch.object(_panel_runtime.GLib, "idle_add", return_value=777), \
             patch.object(_panel_runtime.GLib, "source_remove", side_effect=lambda sid: removed.append(sid) or True):
            page._on_join_ap({"ssid": "CafeWiFi", "secured": True})
            self.assertIn(777, panel.pending)
            page.suspend()
            self.assertEqual(removed, [777])
            self.assertNotIn(777, panel.pending)

    def test_backup_refresh_is_non_blocking_off_main_thread(self) -> None:
        panel = _QueuePanel()
        page = panel_backup.BackupPage(panel)
        self.addCleanup(page.destroy)
        with patch.object(panel_backup.system_audit, "_unit_enabled", side_effect=AssertionError("sync call on main thread")), \
             patch.object(panel_backup.factory_defaults, "list_snapshots", side_effect=AssertionError("sync call on main thread")):
            page.refresh()
        self.assertEqual(len(panel.jobs), 2)  # status probe + audit

    def test_packages_render_supports_2tuple_and_3tuple(self) -> None:
        panel = _QueuePanel()
        with patch.object(panel_packages.software_deps, "installed_pacman_packages", return_value=set()):
            page = panel_packages.PackagesPage(panel)
        self.addCleanup(page.destroy)
        pkg = {"installed_count": 10, "orphans": [], "cache_bytes": 1024, "cache_files": 1, "updates_checked": False}
        dk = {"installed": False, "running": False, "containers": [], "error": ""}

        # 3-tuple must NOT call detect_redundant_packages synchronously
        with patch.object(panel_packages.software_deps, "detect_redundant_packages", side_effect=AssertionError("should use worker result")):
            page._render((pkg, dk, [{"package": "hyprpicker", "replaced_by": "niri"}]))
        self.assertGreaterEqual(len(page.redundant_box.get_children()), 2)

        # 2-tuple legacy fallback still works
        with patch.object(panel_packages.software_deps, "detect_redundant_packages", return_value=[]):
            page._render((pkg, dk))
        self.assertEqual(len(page.redundant_box.get_children()), 1)

    def test_ai_find_models_does_not_wipe_model_entry_or_generation(self) -> None:
        class _AiHost(_QueuePanel, panel_ai.AiPage):
            def __init__(self) -> None:
                super().__init__()
                self.content = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)

        host = _AiHost()
        self.addCleanup(host.content.destroy)
        fake_ws = {
            "active_profile": "p1",
            "active_chat": None,
            "profiles": [{
                "id": "p1",
                "name": "Local",
                "settings": {
                    "provider": "ollama",
                    "endpoint": "http://127.0.0.1:11434",
                    "model": "qwen2.5:14b",
                    "api_key_env": "OPENAI_API_KEY",
                },
            }],
            "conversations": [],
        }
        with patch("ai_store.load", return_value=fake_ws), \
             patch("ai_store.profile", return_value=fake_ws["profiles"][0]), \
             patch("ai_store.current_chat", return_value=None), \
             patch.object(_panel_runtime.GLib, "idle_add", return_value=501), \
             patch.object(_panel_runtime.GLib, "source_remove", return_value=True):
            host.build_ai()
            host._ai_timers.cancel_all()

        # Finding empty list must preserve existing model & generation
        with patch("ai_backend.discover_models", return_value=[]), \
             patch("ai_store.profile", return_value=fake_ws["profiles"][0]):
            host.find_models()
            gen_before = host.model_generation
            host.run_job(0)
            self.assertEqual(host.setting_entries["model"].get_text(), "qwen2.5:14b")
            self.assertEqual(host.model_generation, gen_before)

        # Finding models containing existing selects it without wiping or bumping generation
        with patch("ai_backend.discover_models", return_value=["llama3:8b", "qwen2.5:14b"]), \
             patch("ai_store.profile", return_value=fake_ws["profiles"][0]):
            host.find_models()
            gen_before = host.model_generation
            host.run_job(0)
            self.assertEqual(host.setting_entries["model"].get_text(), "qwen2.5:14b")
            self.assertEqual(host.model_choices.get_active_text(), "qwen2.5:14b")
            self.assertEqual(host.model_generation, gen_before)

        # update_ai_workspace restores ai_refreshing even if ai_store.profile raises
        with patch("ai_store.profile", side_effect=RuntimeError("corrupt")):
            with self.assertRaises(RuntimeError):
                host.update_ai_workspace(fake_ws)
        self.assertFalse(host.ai_refreshing)

    def test_configs_validate_failure_reenables_buttons_and_save_guards_switch(self) -> None:
        panel = _QueuePanel()
        page = panel_configs.ConfigsPage(panel)
        self.addCleanup(page.destroy)
        panel.jobs.clear()
        page._current_id = "niri.layout"
        with patch.object(panel_configs.cfg_backend, "validate_content", side_effect=RuntimeError("validator crashed")):
            page._validate_text_async("niri.layout", "layout {}")
            self.assertFalse(page.validate_btn.get_sensitive())
            self.assertFalse(page.diff_sheet.val_btn.get_sensitive())
            panel.run_job(0)
        self.assertTrue(page.validate_btn.get_sensitive())
        self.assertTrue(page.diff_sheet.val_btn.get_sensitive())

    def test_audio_persist_double_click_guard_and_missing_mute_key(self) -> None:
        class _AudioHost(_QueuePanel, panel_audio.AudioPage):
            def __init__(self) -> None:
                super().__init__()
                self.audio_pw_persist_button = Gtk.Button()
                self.audio_busy = False
                self.audio_generation = 0
                self.audio_deferred_state = None
                self.audio_status = Gtk.Label()
                self.audio_devices = {"sink": Gtk.ComboBoxText()}
                self.audio_devices["sink"].append("s1", "Speaker")
                self.audio_devices["sink"].set_active_id("s1")
                self.audio_state = {"sinks": [{"name": "s1"}]}

        host = _AudioHost()
        self.addCleanup(host.audio_pw_persist_button.destroy)
        self.addCleanup(host.audio_devices["sink"].destroy)
        host._persist_pipewire_runtime()
        host._persist_pipewire_runtime()
        self.assertEqual(len(host.jobs), 1)
        self.assertFalse(host.audio_pw_persist_button.get_sensitive())
        with patch("performance_backend.active_pipewire_quantum_override", return_value=None), \
             patch("system_tweaks_backend.persist_pipewire_runtime", return_value=(True, "ok")), \
             patch("omni_ui.LIVE.refresh"):
            host.run_job(0)
        self.assertTrue(host.audio_pw_persist_button.get_sensitive())
        # Missing "mute" key must not raise KeyError
        host.audio_toggle_mute("sink")
        self.assertEqual(len(host.jobs), 1)

    def test_gaming_refresh_async_and_empty_governors(self) -> None:
        panel = _QueuePanel()
        with patch.object(panel_gaming.cfg_backend, "read_config", return_value={"content": ""}), \
             patch.object(panel_gaming.config_structured, "available_cpu_governors", return_value=[]), \
             patch.object(panel_gaming.gaming_backend, "read_runtime_diagnostics", return_value={"hygiene": {"clean": True}}):
            page = panel_gaming.GamingPage(panel, installed_pkgs=set())
            self.addCleanup(page.destroy)
            self.assertEqual(page.gm_desiredgov.get_active_id(), "powersave")
            panel.jobs.clear()
            page.refresh()
            self.assertEqual(len(panel.jobs), 1)
            page.suspend()

    def test_system_followup_timer_discarded_and_process_snapshot_diff(self) -> None:
        class _SysHost(_QueuePanel, panel_system.SystemPage):
            def __init__(self) -> None:
                super().__init__()
                self.metrics_tick_source = None
                self.metrics_generation = 0
                self.proc_list = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
                self.sensor_detail = Gtk.Label()
                self.sensor_readings = Gtk.Label()
                self.network_detail = Gtk.Label()
                self.metric_values = {k: Gtk.Label() for k in ("cpu", "memory", "gpu", "disk", "download", "upload")}
                self.metric_bars = {k: Gtk.ProgressBar() for k in ("cpu", "memory", "gpu", "disk")}
                self.metric_details = {k: Gtk.Label() for k in ("cpu", "memory", "gpu", "disk")}
                self.metric_sparks = {}
                self.metrics_busy = False
                self.metrics_sampler = types.SimpleNamespace(
                    prime=lambda: None,
                    sample=lambda: {"cpu_percent": 12.0, "memory": {}, "disk": {}, "swap": {}, "temperatures": [{"name": "pkg", "celsius": None}]},
                )
                self.process_sampler = None

        host = _SysHost()
        self.addCleanup(host.proc_list.destroy)
        scheduled: list[tuple[int, object]] = []
        removed: list[int] = []

        def fake_timeout(_ms, fn):
            sid = 900 + len(scheduled)
            scheduled.append((sid, fn))
            return sid

        with patch.object(panel_system.GLib, "timeout_add", side_effect=fake_timeout), \
             patch.object(panel_system.GLib, "source_remove", side_effect=lambda s: removed.append(s) or True):
            host.refresh_metrics(prime=True)
            host.run_job(0)
            self.assertEqual(len(scheduled), 1)
            sid, fn = scheduled[0]
            self.assertIn(sid, host.pending)
            # Firing _followup discards sid from pending
            fn()
            self.assertNotIn(sid, host.pending)
            self.assertIsNone(host._metrics_followup_source)

        # Partial metric dicts handled without KeyError, and process snapshot skips rebuild
        procs = [{"pid": 42, "name": "niri", "user": "me", "cmdline": "niri", "cpu": 1.2, "rss": 4096, "protected": True, "starttime": 1}]
        host._render_processes(procs)
        first = host.proc_list.get_children()
        host._render_processes(procs)
        self.assertEqual(host.proc_list.get_children(), first)

    def test_display_closed_stops_timer_and_focus_idle_and_depth_none(self) -> None:
        panel = _QueuePanel()
        with patch.object(display_controls.night_light, "load_settings", return_value={"enabled": False, "kelvin": 4200, "schedule": False}), \
             patch.object(display_controls.night_light, "detect_backend", return_value=None):
            view = display_controls.DisplaySettings(panel)
        self.addCleanup(view.destroy)
        removed: list[int] = []
        ids = iter([301, 302, 303, 304])
        with patch.object(display_controls.GLib, "idle_add", side_effect=lambda *_a: next(ids)), \
             patch.object(display_controls.GLib, "timeout_add", side_effect=lambda *_a: next(ids)), \
             patch.object(display_controls.GLib, "source_remove", side_effect=lambda s: removed.append(s) or True):
            view.wait_for_confirmation("tok-1", 15)
            # Duplicate wait_for_confirmation removes previous timer + idle first
            view.wait_for_confirmation("tok-2", 15)
            self.assertEqual(set(removed), {301, 302})
            view.closed()
            self.assertEqual(set(removed), {301, 302, 303, 304})
            self.assertEqual(panel.pending, set())
            self.assertIsNone(view.token)

        # depth active_id None safely yields max_bpc=None
        view.depth.set_active(-1)
        self.assertIsNone(view.draft()["max_bpc"])

    def test_quick_overview_defers_probes_and_apply_control_restores_guard(self) -> None:
        class _QuickHost(_QueuePanel, panel_quick.QuickControlsPage, panel_audio.AudioPage):
            def __init__(self) -> None:
                super().__init__()
                self.content = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
                self.surface = "control"
                self.control_stack = Gtk.Stack()
                self.quick_details_revealer = None
                self.media = None
                self.manual_control_refresh = False
                self.control_refresh_button = None
                self.scale_timers = {}
                self.dragging_scales = set()
                self.control_busy = False

        host = _QuickHost()
        self.addCleanup(host.content.destroy)
        with patch.object(quick_controls, "_probe_mic_muted", side_effect=AssertionError("sync probe")), \
             patch.object(quick_controls, "_probe_airplane_mode", side_effect=AssertionError("sync probe")), \
             patch("performance_backend.read_state", side_effect=AssertionError("sync probe")):
            page_widget = quick_controls.build_overview(host)
        self.addCleanup(page_widget.destroy)
        self.assertGreaterEqual(len(host.jobs), 1)

        # Even if a widget setter throws inside apply_control, updating_scales is restored to False
        host.updating_scales = False
        with patch.object(host.scales["volume"], "set_value", side_effect=RuntimeError("boom")):
            with self.assertRaises(RuntimeError):
                host.apply_control({"volume": "Volume: 0.50", "brightness": None})
        self.assertFalse(host.updating_scales)

    def test_wallpaper_filter_rollback_and_snapshot_parity(self) -> None:
        panel = _QueuePanel()
        prefs = types.SimpleNamespace(
            filters={"everyone": True, "questionable": False, "mature": False},
            guard=False,
            rating_filter=Gtk.ComboBoxText(),
            sync_rating_controls=lambda *_: None,
        )
        owner = types.SimpleNamespace(panel=panel, preferences=prefs, notice=Gtk.Label(), filter_changed=lambda: None)
        sidebar = wallpaper_filters_ui.FilterSidebar(owner)
        self.addCleanup(sidebar.destroy)

        btn = sidebar.rating_checks["questionable"]
        btn.set_active(True)
        # Failure during save must restore previous dict (questionable=False), NOT the mutated desired dict!
        with patch.object(wallpaper_filters_ui.backend, "configure_rating_filter", side_effect=RuntimeError("disk full")):
            panel.run_job(-1)
        self.assertFalse(prefs.filters["questionable"])
        self.assertFalse(btn.get_active())

        # Snapshot parity across representative items
        favs = {"/w1"}
        items = [
            {"path": "/w1", "type": "scene", "source": "workshop", "rating": "everyone", "tags": ["Anime"], "title": "One"},
            {"path": "/w2", "type": "video", "source": "local", "rating": "everyone", "tags": ["Nature"], "title": "Two"},
        ]
        snap = sidebar.snapshot()
        for it in items:
            self.assertEqual(sidebar.matches(it, favs), sidebar.matches_snapshot(it, favs, snap))

    def test_wallpaper_inspector_stale_error_does_not_hide_props(self) -> None:
        panel = _QueuePanel()
        owner = types.SimpleNamespace(
            panel=panel,
            settings={},
            assets=Gtk.Entry(),
            _schedule_audio_save=lambda *_: None,
            apply_selected=lambda *_: None,
        )
        insp = wallpaper_inspector_ui.WallpaperInspectorPanel(owner, {})
        self.addCleanup(insp.destroy)
        item_a = {"path": "/a", "type": "scene", "project_json": "/a/project.json"}
        item_b = {"path": "/b", "type": "scene", "project_json": "/b/project.json"}
        insp.current_item = item_a
        insp._load_scene_properties(item_a, saved_map={})
        insp.current_item = item_b
        insp._load_scene_properties(item_b, saved_map={})
        insp.scene_props_box.set_no_show_all(False)
        insp.scene_props_box.show()
        # Fail stale request #0
        job_old = panel.jobs[0]
        if job_old["failed"]:
            job_old["failed"]("old error")
        self.assertTrue(insp.scene_props_box.get_visible())

    def test_wallpaper_settings_non_blocking_init(self) -> None:
        panel = _QueuePanel()
        owner = types.SimpleNamespace(panel=panel, settings={}, reload_catalog=lambda *_: None)
        with patch.object(wallpaper_settings_ui.subprocess, "run", side_effect=AssertionError("sync systemctl")), \
             patch.object(wallpaper_settings_ui.sw, "local_workshop_state", side_effect=AssertionError("sync workshop")):
            view = wallpaper_settings_ui.WallpaperSettingsView(owner)
        self.addCleanup(view.destroy)
        self.assertGreaterEqual(len(panel.jobs), 2)

    def test_workshop_comments_auth_sentinel_and_stale_wid(self) -> None:
        panel = _QueuePanel(stringify_errors=True)
        prompted: list[bool] = []
        browser = types.SimpleNamespace(
            panel=panel,
            notice=Gtk.Label(),
            prompt_steam_login=lambda after=None: prompted.append(True),
        )
        cp = wallpaper_workshop_ui.CommentsPanel(browser)
        self.addCleanup(cp.destroy)
        cp.wid = "111"
        cp.creator = "alice"
        cp.post_btn.set_sensitive(True)
        cp.entry.set_sensitive(True)
        cp.entry.set_text("hello!")
        with patch.object(wallpaper_workshop_ui.sw, "load_session", return_value={"authenticated": True}), \
             patch.object(wallpaper_workshop_ui.sw, "post_comment", side_effect=sw.SteamAuthRequiredError("login")):
            cp.submit()
            panel.run_job(-1)
        self.assertEqual(prompted, [True])

        # Stale comment post finishing after switching to wid="222" must not overwrite "222"'s header
        cp.wid = "111"
        cp.entry.set_text("late comment")
        with patch.object(wallpaper_workshop_ui.sw, "load_session", return_value={"authenticated": True}), \
             patch.object(wallpaper_workshop_ui.sw, "post_comment", return_value={"total": 99, "comments": []}):
            cp.submit()
            cp.wid = "222"
            cp.header_lbl.set_text("Comments (2)")
            panel.run_job(-1)
        self.assertEqual(cp.header_lbl.get_text(), "Comments (2)")

    def test_media_controls_tracks_and_cancels_coalesce_timer(self) -> None:
        panel = _QueuePanel()
        view = media_controls.MediaControls(panel)
        self.addCleanup(view.destroy)
        view.media_changes = types.SimpleNamespace(
            changed=threading.Event(),
            close=lambda: None,
            thread=types.SimpleNamespace(ident=None),
        )
        view.timer_source = 41
        panel.pending.add(41)
        removed: list[int] = []
        with patch.object(media_controls.GLib, "timeout_add", return_value=88), \
             patch.object(media_controls.GLib, "source_remove", side_effect=lambda s: removed.append(s) or True):
            view.schedule_change(view.change_epoch)
            self.assertEqual(view._change_source, 88)
            view.suspend()
        self.assertEqual(removed, [88, 41])
        self.assertIsNone(view._change_source)

    def test_performance_fill_rows_snapshot_and_partial_hw(self) -> None:
        panel = _QueuePanel()
        page = panel_performance.PerformancePage(panel)
        self.addCleanup(page.destroy)
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        self.addCleanup(box.destroy)
        rows = [("CPU", "OK", "ok"), ("GPU", "Idle", "info")]
        page._fill_rows(box, rows)
        first = box.get_children()
        page._fill_rows(box, rows)
        self.assertEqual(box.get_children(), first)
        # Missing/partial sensor fields must not raise KeyError
        page._render_hw({})
        page.suspend()

    def test_preferences_clock_stops_when_panel_dead(self) -> None:
        panel = _QueuePanel()
        page = panel_preferences.PreferencesPage(panel)
        self.addCleanup(page.destroy)
        panel.alive = False
        self.assertEqual(page._tick_clock(), GLib.SOURCE_REMOVE)
        self.assertIsNone(page._clock_source)

    def test_remote_virtualization_storage_security_language_bt_partial_dicts(self) -> None:
        panel = _QueuePanel()
        rem = panel_remote.RemotePage(panel)
        self.addCleanup(rem.destroy)
        rem._render_remote(({}, None))
        first_sun = rem.sunshine_status_box.get_children()
        rem._render_remote(({}, None))
        self.assertEqual(rem.sunshine_status_box.get_children(), first_sun)

        virt = panel_virtualization.VirtualizationPage(panel)
        self.addCleanup(virt.destroy)
        virt._render_all(({}, {}, []))

        stor = panel_storage.StoragePage(panel)
        self.addCleanup(stor.destroy)
        payload = {"disks": [{"path": "/dev/sda", "partitions": [{"path": "/dev/sda1", "percent": 50}]}]}
        stor._done(payload)
        first_disks = stor.disks_box.get_children()
        stor._done(payload)
        self.assertEqual(stor.disks_box.get_children(), first_disks)

        sec = panel_security.SecurityPage(panel)
        self.addCleanup(sec.destroy)
        sec._render(({}, {}, {}))
        # Privileged refresh supersedes in-flight unprivileged refresh
        panel.jobs.clear()
        with patch.object(panel_security.backend, "read_ufw", side_effect=[
            {"installed": True, "active": True, "needs_auth": False, "rules": [{"num": "1", "to": "22", "direction": "IN", "action": "ALLOW", "source": "Anywhere"}]},
            {"installed": True, "active": False, "needs_auth": True, "rules": []},
        ]), patch.object(panel_security.backend, "read_account_state", return_value={}), \
             patch.object(panel_security, "probe_docker_ufw_caveat", return_value={}):
            sec.refresh(privileged=False)
            sec.refresh(privileged=True)
            panel.run_job(1)
            self.assertEqual(len(sec.rules_box.get_children()), 1)
            panel.run_job(0)
            self.assertEqual(len(sec.rules_box.get_children()), 1)

        with patch.object(language_controls.backend, "read_preferences", side_effect=OSError("missing")):
            lang = language_controls.LanguageSettings(panel)
        self.addCleanup(lang.destroy)
        self.assertEqual(lang.ui.get_active_id(), "system")

        bt = bluetooth_controls.BluetoothPolicyControls(panel)
        self.addCleanup(bt.destroy)
        bt.show_state({})
        self.assertFalse(bt.saved)

    def test_appearance_palette_preview_cache_skips_redundant_css_reload(self) -> None:
        class _AppHost(_QueuePanel, panel_appearance.AppearancePage):
            def get_pango_context(self):
                return Gtk.Label().get_pango_context()

            def get_settings(self):
                return Gtk.Settings.get_default()

            def get_style_context(self):
                return Gtk.Label().get_style_context()

        host = _AppHost()
        host.surface = "control"
        host.control_stack = Gtk.Stack()
        entry = host._build_appearance()
        self.addCleanup(entry.widget.destroy)
        with patch.object(host.palette_swatches[0], "load_from_data", side_effect=AssertionError("redundant reload")):
            host.opacity_scale.set_value(85)


class ContractInvariantTests(unittest.TestCase):
    OWNED_FILES = sorted([
        *(f"panel_{x}.py" for x in (
            "ai", "appearance", "audio", "backup", "bluetooth", "capture", "configs",
            "gaming", "logs", "network", "packages", "performance", "preferences",
            "quick", "remote", "security", "services", "storage", "system", "virtualization",
        )),
        "bluetooth_controls.py", "desktop_controls.py", "display_controls.py",
        "language_controls.py", "media_controls.py", "quick_controls.py",
        "system_controls.py", "wallpaper_controls.py", "wallpaper_filters_ui.py",
        "wallpaper_inspector_ui.py", "wallpaper_settings_ui.py", "wallpaper_workshop_ui.py",
    ])

    def test_all_owned_and_extracted_modules_satisfy_hygiene_and_contracts(self) -> None:
        submods = sorted(p.name for p in SHELL_DIR.glob("_panel_*.py"))
        all_files = self.OWNED_FILES + submods
        self.assertEqual(len(self.OWNED_FILES), 32)
        self.assertGreaterEqual(len(submods), 8)

        for fname in all_files:
            path = SHELL_DIR / fname
            src = path.read_text(encoding="utf-8")
            tree = ast.parse(src, filename=str(path))
            mod = importlib.import_module(fname[:-3])
            self.assertIsNotNone(mod)

            for lineno, line in enumerate(src.splitlines(), 1):
                self.assertIsNone(
                    re.search(r"\b(TODO|FIXME|XXX|HACK)\b", line),
                    f"placeholder marker in {fname}:{lineno}",
                )

            mod_aliases: dict[str, str] = {}
            for node in ast.walk(tree):
                if isinstance(node, ast.Expr) and isinstance(node.value, ast.Call):
                    fn = node.value.func
                    if (isinstance(fn, ast.Attribute) and isinstance(fn.value, ast.Name)
                            and fn.value.id == "GLib"
                            and fn.attr in ("idle_add", "timeout_add", "timeout_add_seconds")):
                        self.fail(f"untracked GLib.{fn.attr} in {fname}:{node.lineno}")
                if isinstance(node, ast.ExceptHandler):
                    self.assertIsNotNone(node.type, f"bare except in {fname}:{node.lineno}")
                    if (isinstance(node.type, ast.Name) and node.type.id == "Exception"
                            and len(node.body) == 1 and isinstance(node.body[0], ast.Pass)):
                        self.fail(f"silent except Exception: pass in {fname}:{node.lineno}")
                if isinstance(node, ast.Call) and isinstance(node.func, ast.Attribute):
                    self.assertNotIn(
                        node.func.attr,
                        ("set_markup", "set_tooltip_markup", "set_use_markup"),
                        f"unescaped markup call in {fname}:{node.lineno}",
                    )
                if isinstance(node, ast.Import):
                    for alias in node.names:
                        if (SHELL_DIR / f"{alias.name}.py").is_file():
                            mod_aliases[alias.asname or alias.name] = alias.name
                elif isinstance(node, ast.ImportFrom) and node.module and (SHELL_DIR / f"{node.module}.py").is_file():
                    target = importlib.import_module(node.module)
                    for alias in node.names:
                        self.assertTrue(
                            hasattr(target, alias.name),
                            f"missing symbol {node.module}.{alias.name} imported by {fname}:{node.lineno}",
                        )
            for node in ast.walk(tree):
                if isinstance(node, ast.Attribute) and isinstance(node.value, ast.Name):
                    mname = mod_aliases.get(node.value.id)
                    if mname:
                        target = importlib.import_module(mname)
                        self.assertTrue(
                            hasattr(target, node.attr),
                            f"missing attr {mname}.{node.attr} referenced in {fname}:{node.lineno}",
                        )


if __name__ == "__main__":
    unittest.main()
