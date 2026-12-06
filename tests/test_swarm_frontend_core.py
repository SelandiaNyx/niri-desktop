"""Regression tests for frontend-core architecture, lifecycle, security, state, and CSS refactors."""
from __future__ import annotations

import contextlib
import json
import math
import os
import pathlib
import queue
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import types
import unittest
from unittest import mock

ROOT = pathlib.Path(__file__).resolve().parent.parent
SHELL_DIR = ROOT / "niri" / "shell"
if str(SHELL_DIR) not in sys.path:
    sys.path.insert(0, str(SHELL_DIR))

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
gi.require_version("GdkPixbuf", "2.0")
from gi.repository import Gdk, GdkPixbuf, GLib, Gtk

import _ui_probe_parsers
import _ui_runtime
import _ui_wl_paste
import clipboard_menu
import command_palette
import control_widgets
import display_canvas
import drafting_widgets
import frontend_state
import i18n
import island
import language_settings
import live_probe
import navigation_catalog
import omni_ui
import page_host
import panel
import panel_motion
import panel_support
import polkit_agent
import scroll_guard

_GTK_OK = bool(Gtk.init_check([])[0])


def _require_gtk(test_fn):
    return unittest.skipUnless(_GTK_OK, "GTK3 display backend not available")(test_fn)


@contextlib.contextmanager
def _temp_env(**updates: str | None):
    saved = {k: os.environ.get(k) for k in updates}
    try:
        for key, value in updates.items():
            if value is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = value
        yield
    finally:
        for key, old in saved.items():
            if old is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = old


class TestUiRuntimeHelpers(unittest.TestCase):
    def test_sanitize_untrusted_text_strips_ansi_bidi_and_controls(self) -> None:
        raw = "\x1b[31mDanger\x1b[0m \x1b]0;title\x07\u202eevil\u202c\u2066iso\u2069\u200f\x00\x07\x7f\x9b"
        cleaned = _ui_runtime.sanitize_untrusted_text(raw)
        self.assertNotIn("\x1b", cleaned)
        self.assertNotIn("\u202e", cleaned)
        self.assertNotIn("\u2066", cleaned)
        self.assertNotIn("\u200f", cleaned)
        self.assertNotIn("\x00", cleaned)
        self.assertNotIn("\x07", cleaned)
        self.assertIn("Danger", cleaned)
        self.assertIn("evil", cleaned)
        self.assertIn("iso", cleaned)

    def test_sanitize_untrusted_text_newlines_and_max_len_and_unicode(self) -> None:
        text = "网络 https://example.com/a?b=1\r\n第二行\t内容"
        inline = _ui_runtime.sanitize_untrusted_text(text, preserve_newlines=False)
        self.assertNotIn("\n", inline)
        self.assertNotIn("\r", inline)
        self.assertIn("网络", inline)
        self.assertIn("https://example.com/a?b=1", inline)

        multi = _ui_runtime.sanitize_untrusted_text(text, preserve_newlines=True)
        self.assertIn("\n", multi)
        self.assertIn("第二行", multi)

        capped = _ui_runtime.sanitize_untrusted_text("abcdefghij", max_len=5)
        self.assertLessEqual(len(capped), 5)

    def test_resolve_display_id_isolates_broadway_from_wayland(self) -> None:
        wayland_id = _ui_runtime.resolve_display_id({"WAYLAND_DISPLAY": "wayland-1"})
        self.assertEqual(wayland_id, "wayland_1")

        broadway_id = _ui_runtime.resolve_display_id(
            {
                "WAYLAND_DISPLAY": "wayland-1",
                "GDK_BACKEND": "broadway",
                "BROADWAY_DISPLAY": ":87",
            }
        )
        self.assertTrue(broadway_id.startswith("broadway_"))
        self.assertIn("87", broadway_id)
        self.assertNotEqual(broadway_id, wayland_id)

    def test_safe_source_remove_ignores_none_zero_and_errors(self) -> None:
        calls: list[int] = []
        fake_glib = types.SimpleNamespace(source_remove=lambda sid: calls.append(sid))
        _ui_runtime.safe_source_remove(None, glib=fake_glib)
        _ui_runtime.safe_source_remove(0, glib=fake_glib)
        _ui_runtime.safe_source_remove(42, glib=fake_glib)
        self.assertEqual(calls, [42])

        bad_glib = types.SimpleNamespace(source_remove=mock.Mock(side_effect=GLib.Error("gone")))
        _ui_runtime.safe_source_remove(7, glib=bad_glib)
        bad_glib.source_remove.assert_called_once_with(7)

    def test_widget_alive_and_set_accessible_name_none_safe(self) -> None:
        self.assertFalse(_ui_runtime.widget_alive(None))
        self.assertFalse(_ui_runtime.widget_alive(types.SimpleNamespace(in_destruction=lambda: True)))
        self.assertTrue(_ui_runtime.widget_alive(types.SimpleNamespace(in_destruction=lambda: False)))

        no_atk = types.SimpleNamespace(get_accessible=lambda: None)
        _ui_runtime.set_accessible_name(no_atk, "Close")

        atk = mock.Mock()
        with_atk = types.SimpleNamespace(get_accessible=lambda: atk)
        _ui_runtime.set_accessible_name(with_atk, "Close")
        atk.set_name.assert_called_once_with("Close")


class TestFrontendStateSafety(unittest.TestCase):
    def setUp(self) -> None:
        self._cancel_timer()

    def tearDown(self) -> None:
        self._cancel_timer()

    @staticmethod
    def _cancel_timer() -> None:
        with frontend_state._LOCK:
            timer = frontend_state._MIRROR_TIMER
            if timer is not None:
                timer.cancel()
                frontend_state._MIRROR_TIMER = None
            frontend_state._MIRROR_DIRTY = False
            frontend_state._CACHE = None
            frontend_state._CACHE_PATH = None
            frontend_state._CACHE_SIG = None
            frontend_state._LAST_MIRROR_SAVE = 0.0

    def test_strict_bool_int_non_aliasing(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            with _temp_env(XDG_STATE_HOME=tmp):
                frontend_state.set_value("perf.auto_dynamic", True)
                self.assertIs(frontend_state.get("perf.auto_dynamic"), True)
                frontend_state.set_value("perf.auto_dynamic", 1)
                self.assertEqual(frontend_state.get("perf.auto_dynamic"), 1)
                self.assertIsNot(frontend_state.get("perf.auto_dynamic"), True)
                frontend_state.set_value("perf.auto_dynamic", False)
                self.assertIs(frontend_state.get("perf.auto_dynamic"), False)
                frontend_state.set_value("perf.auto_dynamic", 0)
                self.assertIsNot(frontend_state.get("perf.auto_dynamic"), False)

    def test_mutable_values_are_cloned_on_read_and_write(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            with _temp_env(XDG_STATE_HOME=tmp):
                payload = {"nested": [1, 2]}
                frontend_state.set_value("perf.work_mode", payload)
                payload["nested"].append(999)
                loaded = frontend_state.get("perf.work_mode")
                self.assertEqual(loaded, {"nested": [1, 2]})
                loaded["nested"].append(888)
                self.assertEqual(frontend_state.get("perf.work_mode"), {"nested": [1, 2]})
                exported = frontend_state.export_all()
                exported["perf.work_mode"]["nested"].append(777)
                self.assertEqual(frontend_state.get("perf.work_mode"), {"nested": [1, 2]})

    def test_mirror_timer_pinned_to_original_path_across_xdg_switch(self) -> None:
        with tempfile.TemporaryDirectory() as dir_a, tempfile.TemporaryDirectory() as dir_b:
            with _temp_env(XDG_STATE_HOME=dir_a):
                frontend_state.set_value("perf.work_mode", "from_a")
                path_a = frontend_state.state_path()
                # Trigger debounced mirror write
                frontend_state.mirror("perf.work_mode", "mirrored_a")
                self.assertTrue(frontend_state._MIRROR_DIRTY)
            # Switch XDG_STATE_HOME before deferred flush runs
            with _temp_env(XDG_STATE_HOME=dir_b):
                path_b = frontend_state.state_path()
                frontend_state._flush_mirror_timer()
                self.assertFalse(path_b.exists())
                data_a = json.loads(path_a.read_text(encoding="utf-8"))
                self.assertEqual(data_a["perf.work_mode"], "mirrored_a")

    def test_set_value_and_reset_prefix_cancel_pending_mirror_timer(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            with _temp_env(XDG_STATE_HOME=tmp):
                frontend_state.set_value("perf.work_mode", "a")
                frontend_state.mirror("perf.work_mode", "b")
                self.assertTrue(frontend_state._MIRROR_DIRTY)
                frontend_state.set_value("perf.work_mode", "c")
                self.assertFalse(frontend_state._MIRROR_DIRTY)
                self.assertIsNone(frontend_state._MIRROR_TIMER)

                frontend_state.mirror("perf.gaming_vrr", False)
                self.assertTrue(frontend_state._MIRROR_DIRTY)
                frontend_state.reset_prefix("perf.")
                self.assertFalse(frontend_state._MIRROR_DIRTY)
                self.assertIsNone(frontend_state._MIRROR_TIMER)

    def test_flush_on_exit_does_not_recreate_deleted_directory(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        deleted_dir = pathlib.Path(tmp.name)
        try:
            with _temp_env(XDG_STATE_HOME=str(deleted_dir)):
                frontend_state.set_value("perf.work_mode", "a")
                frontend_state.mirror("perf.work_mode", "b")
        finally:
            tmp.cleanup()
        self.assertFalse(deleted_dir.exists())
        frontend_state._flush_on_exit()
        self.assertFalse(deleted_dir.exists())


class TestPageHost(unittest.TestCase):
    @_require_gtk
    def test_ensure_preserves_visibility_order_destroys_placeholder_and_blocks_reentrancy(self) -> None:
        stack = Gtk.Stack()
        events: list[tuple[str, str]] = []
        fake_panel = types.SimpleNamespace(
            page_visible=lambda _name: True,
            _page_shown=lambda name: events.append(("shown", name)),
            _page_hidden=lambda name: events.append(("hidden", name)),
            _page_dispose=lambda name: events.append(("dispose", name)),
        )
        host_ref: dict[str, page_host.PageHost] = {}

        def make_reentrant():
            return host_ref["host"].ensure("b")

        host = page_host.PageHost(
            fake_panel,
            stack,
            [
                page_host.PageSpec("a", "A", lambda: Gtk.Label(label="Page A")),
                page_host.PageSpec("b", "B", make_reentrant),
                page_host.PageSpec("c", "C", lambda: Gtk.Label(label="Page C")),
            ],
        )
        host_ref["host"] = host
        stack.set_visible_child_name("a")
        placeholder_a = host.placeholders["a"]
        destroyed = []
        placeholder_a.connect("destroy", lambda *_args: destroyed.append(True))

        entry_a = host.ensure("a")
        self.assertEqual(stack.get_visible_child_name(), "a")
        self.assertEqual(stack.child_get_property(entry_a.widget, "position"), 0)
        self.assertTrue(destroyed)
        self.assertIn(("shown", "a"), events)

        with self.assertRaises(RuntimeError):
            host.ensure("b")

        host.dispose()
        count_after_first = events.count(("dispose", "a"))
        self.assertEqual(count_after_first, 1)
        host.dispose()
        self.assertEqual(events.count(("dispose", "a")), 1)
        with self.assertRaises(RuntimeError):
            host.ensure("c")


class TestI18nAndNavigationCatalog(unittest.TestCase):
    def setUp(self) -> None:
        self._prev_override = i18n._language_override
        i18n.set_language(None)
        i18n.clear_cache()

    def tearDown(self) -> None:
        i18n.set_language(self._prev_override)
        i18n.clear_cache()

    def test_i18n_is_chinese_and_cache_invalidation_and_monkeypatch(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            cfg_dir = os.path.join(tmp, "cfg")
            state_dir = os.path.join(tmp, "state")
            with _temp_env(
                XDG_CONFIG_HOME=cfg_dir,
                XDG_STATE_HOME=state_dir,
                LC_ALL="zh_CN.UTF-8",
                LC_MESSAGES=None,
                LANG="zh_CN.UTF-8",
            ):
                i18n.clear_cache()
                self.assertEqual(i18n.get_language(), "zh_CN")
                self.assertTrue(i18n.is_chinese())
                self.assertEqual(i18n.tr("Network", "网络"), "网络")
                self.assertEqual(i18n.tr_legacy("Network · 网络"), "网络")

            with _temp_env(
                XDG_CONFIG_HOME=cfg_dir,
                XDG_STATE_HOME=state_dir,
                LC_ALL="en_US.UTF-8",
                LC_MESSAGES=None,
                LANG="en_US.UTF-8",
            ):
                self.assertEqual(i18n.get_language(), "en_US")
                self.assertFalse(i18n.is_chinese())
                self.assertEqual(i18n.tr("Network", "网络"), "Network")
                self.assertEqual(i18n.tr_legacy("Network · 网络"), "Network")

            with _temp_env(
                XDG_CONFIG_HOME=cfg_dir,
                XDG_STATE_HOME=state_dir,
                LC_ALL=None,
                LC_MESSAGES=None,
                LANG="en_US.UTF-8",
            ):
                language_settings.save_ui_language("zh_CN")
                self.assertTrue(i18n.is_chinese())
                language_settings.save_ui_language("en_US")
                self.assertFalse(i18n.is_chinese())

                # Monkeypatching resolve_ui_language must bypass stat cache
                with mock.patch.object(language_settings, "resolve_ui_language", return_value="zh_CN"):
                    self.assertEqual(i18n.get_language(), "zh_CN")
                    self.assertTrue(i18n.is_chinese())

    def test_navigation_catalog_page_by_key_and_resolve_route(self) -> None:
        self.assertEqual(set(navigation_catalog.PAGE_BY_KEY.keys()), set(navigation_catalog.PAGE_KEYS))
        for key in navigation_catalog.PAGE_KEYS:
            self.assertEqual(navigation_catalog.resolve_route(key), (key, None))
        self.assertEqual(navigation_catalog.resolve_route("nonexistent_page_key"), ("quick", None))


class TestScrollGuard(unittest.TestCase):
    @_require_gtk
    def test_hooks_only_scroll_sensitive_controls_and_dynamic_children(self) -> None:
        box = Gtk.Box()
        label = Gtk.Label(label="plain")
        combo = Gtk.ComboBoxText()
        scale = Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, 0, 10, 1)
        spin = Gtk.SpinButton.new_with_range(0, 10, 1)
        for child in (label, combo, scale, spin):
            box.pack_start(child, False, False, 0)

        scroller = Gtk.ScrolledWindow()
        scroller.add(box)
        scroll_guard.protect(scroller)

        self.assertTrue(getattr(scroller, "_selandia_scroll_guard", False))
        self.assertTrue(getattr(label, "_selandia_scroll_guard", False))
        self.assertFalse(getattr(label, "_selandia_scroll_hooked", False))
        self.assertTrue(getattr(combo, "_selandia_scroll_hooked", False))
        self.assertTrue(getattr(scale, "_selandia_scroll_hooked", False))
        self.assertTrue(getattr(spin, "_selandia_scroll_hooked", False))

        # Dynamically added scale via Gtk.Container.add emits ::add and gets hooked
        late_scale = Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, 0, 5, 1)
        late_label = Gtk.Label(label="late")
        box.add(late_scale)
        box.add(late_label)
        self.assertTrue(getattr(late_scale, "_selandia_scroll_hooked", False))
        self.assertTrue(getattr(late_label, "_selandia_scroll_guard", False))
        self.assertFalse(getattr(late_label, "_selandia_scroll_hooked", False))


class TestPanelCoreContracts(unittest.TestCase):
    def test_panel_monitor_none_and_animations_enabled_none_settings(self) -> None:
        self.assertIsNone(panel_support.panel_monitor(None))
        fake_widget = types.SimpleNamespace(get_settings=lambda: None)
        self.assertIsInstance(panel_motion.animations_enabled(fake_widget), bool)

    def test_settings_page_specs_cover_all_settings_pages(self) -> None:
        specs = panel._SETTINGS_PAGE_SPECS
        self.assertGreaterEqual(len(specs), 17)
        for key, (mod_name, fn_name) in specs.items():
            self.assertTrue(
                mod_name.startswith("panel_") or mod_name.endswith("_controls"),
                f"{key} -> {mod_name}",
            )
            self.assertTrue(fn_name, f"{key} missing builder name")

    def test_perf_epoch_drops_stale_header_read(self) -> None:
        synced: list[dict] = []
        queued_jobs: list[tuple] = []
        fake = types.SimpleNamespace(
            _perf_epoch=0,
            sync_header_perf=lambda st: synced.append(st),
            feedback=lambda _msg: None,
            work=lambda op, done=None, commit=False: queued_jobs.append((op, done, commit)),
        )
        fake._next_perf_epoch = types.MethodType(panel.Panel._next_perf_epoch, fake)

        panel.Panel._init_header_perf(fake)
        panel.Panel.cycle_header_perf(fake)
        self.assertEqual(len(queued_jobs), 2)
        # Deliver newer cycle result, then older initial read_state result
        _, init_done, _ = queued_jobs[0]
        _, cycle_done, _ = queued_jobs[1]
        cycle_done({"label": "Boost", "mode": "performance"})
        init_done({"label": "Stale", "mode": "balanced"})
        self.assertEqual(synced, [{"label": "Boost", "mode": "performance"}])

    def test_schedule_idle_tracks_and_cancels_on_destroy(self) -> None:
        removed: list[int] = []
        fake = types.SimpleNamespace(
            alive=True,
            pending=set(),
            page_host=None,
            get_application=lambda: None,
            rebuilding=False,
        )
        with (
            mock.patch.object(panel.GLib, "idle_add", return_value=321),
            mock.patch.object(panel.GLib, "source_remove", side_effect=removed.append),
        ):
            sid = panel.Panel._schedule_idle(fake, lambda: False)
            self.assertEqual(sid, 321)
            self.assertIn(321, fake.pending)
            panel.Panel.on_destroy(fake)
        self.assertIn(321, removed)
        self.assertEqual(fake.pending, set())

    def test_page_dispose_invokes_dispose_or_cleanup(self) -> None:
        calls: list[str] = []
        entries = {
            "with_dispose": types.SimpleNamespace(content=types.SimpleNamespace(dispose=lambda: calls.append("dispose"))),
            "with_cleanup": types.SimpleNamespace(content=types.SimpleNamespace(cleanup=lambda: calls.append("cleanup"))),
        }
        fake = types.SimpleNamespace(
            _page_hidden=lambda name: calls.append(f"hide:{name}"),
            page_host=types.SimpleNamespace(entries=entries),
        )
        panel.Panel._page_dispose(fake, "with_dispose")
        panel.Panel._page_dispose(fake, "with_cleanup")
        self.assertEqual(calls, ["hide:with_dispose", "dispose", "hide:with_cleanup", "cleanup"])

    def test_work_noops_when_application_is_none(self) -> None:
        fake = types.SimpleNamespace(alive=True, get_application=lambda: None)
        ran = []
        panel.Panel.work(fake, lambda: ran.append(1))
        self.assertEqual(ran, [])


class TestOmniUiAndLiveProbe(unittest.TestCase):
    def test_reexports_and_format_display_path_cache(self) -> None:
        for sym in (
            "ConfigProvenanceStrip",
            "DependencyStrip",
            "SubtabBar",
            "PerformanceQuickStrip",
            "format_display_path",
            "omni_action_grid",
            "bento_card",
            "capability_badge",
            "inline_install_callout",
        ):
            self.assertTrue(hasattr(omni_ui, sym), f"omni_ui missing re-export {sym}")

        p = str(omni_ui.BASE / "config.kdl")
        self.assertEqual(omni_ui.format_display_path(p), "~/.config/niri/config.kdl")
        self.assertEqual(omni_ui.format_display_path(p), "~/.config/niri/config.kdl")
        self.assertEqual(omni_ui.format_display_path(str(omni_ui.BASE)), "~/.config/niri/.")

    def test_live_binding_registry_stale_probe_and_release_panel_and_monitor_debounce(self) -> None:
        reg = omni_ui.LiveBindingRegistry()
        applied: list[object] = []
        fake_widget = types.SimpleNamespace(in_destruction=lambda: False)
        binding = omni_ui._Binding(
            panel=object(),
            key="net.dns",
            widget=fake_widget,
            setter=lambda lv: applied.append(lv.value),
            config_id=None,
            page_key="network",
        )
        reg._bindings.append(binding)
        reg._by_key["net.dns"] = [binding]
        reg._key_gen["net.dns"] = 5

        stale_lv = live_probe.LiveValue(
            key="net.dns", value="1.1.1.1", disk="1.1.1.1",
            sync=live_probe.SYNC_LIVE, source="test", config_id=None, path=None, line=None,
        )
        fresh_lv = live_probe.LiveValue(
            key="net.dns", value="9.9.9.9", disk="9.9.9.9",
            sync=live_probe.SYNC_LIVE, source="test", config_id=None, path=None, line=None,
        )

        reg._apply_results({"net.dns": stale_lv}, probe_token=4)
        self.assertEqual(applied, [])

        reg._apply_results({"net.dns": fresh_lv}, probe_token=5)
        self.assertEqual(applied, ["9.9.9.9"])

        # release_panel drops only the destroyed panel's in-flight token
        panel_a = object()
        panel_b = object()
        reg._inflight_tokens[1] = (id(panel_a), {"network"})
        reg._inflight_tokens[2] = (id(panel_b), {"audio"})
        reg._recompute_inflight()
        self.assertEqual(reg._in_flight_pages, {"network", "audio"})
        reg.release_panel(panel_a)
        self.assertEqual(reg._in_flight_pages, {"audio"})
        self.assertTrue(reg._in_flight)
        reg.release_panel(panel_b)
        self.assertEqual(reg._in_flight_pages, set())
        self.assertFalse(reg._in_flight)

        # _release_monitor cancels pending debounce timer and monitor
        fake_mon = mock.Mock()
        reg._monitors["/tmp/fake.conf"] = (fake_mon, 1, {"net.dns": 1})
        reg._monitor_debounce["/tmp/fake.conf"] = 999
        with mock.patch.object(omni_ui, "safe_source_remove") as mock_rm:
            reg._release_monitor("/tmp/fake.conf", "net.dns")
        mock_rm.assert_called_once_with(999)
        fake_mon.cancel.assert_called_once()
        self.assertNotIn("/tmp/fake.conf", reg._monitor_debounce)

    @_require_gtk
    def test_omni_slider_corrupt_state_and_action_grid_zero_columns(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            with _temp_env(XDG_STATE_HOME=tmp):
                frontend_state.set_value("perf.work_mode", "not-a-number")
                fake_panel = types.SimpleNamespace(alive=True, work=lambda *_a, **_kw: None, feedback=lambda *_a: None)
                row, scale = omni_ui.omni_slider(fake_panel, "perf.work_mode", "Scale", 10.0, 50.0, 1.0)
                self.assertIsInstance(row, Gtk.Box)
                self.assertGreaterEqual(scale.get_value(), 10.0)
                self.assertLessEqual(scale.get_value(), 50.0)
                row.destroy()

        grid = omni_ui.omni_action_grid([("Action", "view-refresh-symbolic", lambda: None)], columns=0)
        self.assertIsInstance(grid, Gtk.Grid)

    def test_probe_parsers_reexported_and_work(self) -> None:
        self.assertIs(live_probe.parse_scx_ops, _ui_probe_parsers.parse_scx_ops)
        self.assertIs(live_probe.parse_systemctl_show, _ui_probe_parsers.parse_systemctl_show)
        parsed = _ui_probe_parsers.parse_systemctl_show(
            "Id=NetworkManager.service\nActiveState=active\nSubState=running\n"
        )
        self.assertEqual(
            parsed,
            {"NetworkManager.service": {"Id": "NetworkManager.service", "ActiveState": "active", "SubState": "running"}},
        )
        self.assertEqual(_ui_probe_parsers._strip_url_scheme("https://example.org/x"), "example.org/x")


class TestSharedWidgetsAndCanvases(unittest.TestCase):
    def test_control_widgets_guide_dismissed_corrupt_and_atomic(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            with _temp_env(XDG_STATE_HOME=tmp):
                path = control_widgets._guide_state_path()
                path.parent.mkdir(parents=True, exist_ok=True)
                # Non-dict JSON
                path.write_text("[]", encoding="utf-8")
                self.assertFalse(control_widgets._guide_dismissed("network"))
                control_widgets._set_guide_dismissed("network")
                self.assertTrue(control_widgets._guide_dismissed("network"))

                # Corrupt JSON recovery
                path.write_text("{broken json", encoding="utf-8")
                self.assertFalse(control_widgets._guide_dismissed("audio"))
                control_widgets._set_guide_dismissed("audio")
                self.assertTrue(control_widgets._guide_dismissed("audio"))

    @_require_gtk
    def test_icon_button_none_accessible_safe(self) -> None:
        with mock.patch.object(Gtk.Button, "get_accessible", return_value=None):
            btn, img = control_widgets.icon_button("window-close-symbolic", "Close", lambda *_: None, "icon-btn")
            self.assertIsInstance(btn, Gtk.Button)
            self.assertIsInstance(img, Gtk.Image)

    @_require_gtk
    def test_drafting_widgets_nan_guards_and_hero_summary_diff_skip(self) -> None:
        wf = drafting_widgets.TelemetryWaveform()
        wf.push(0.5)
        wf.push(float("nan"))
        wf.push(float("inf"))
        wf.push(float("-inf"))
        self.assertEqual(list(wf._points), [0.5])

        gauge = drafting_widgets.PhiGauge("CPU")
        gauge.set_value(0.42)
        gauge.set_value(float("nan"))
        gauge.set_value(float("inf"))
        self.assertAlmostEqual(gauge._value, 0.42, places=4)

        hero = drafting_widgets.DraftingHero("network")
        summary = {"bound": 4, "synced": 3, "override": 1, "drift": 0, "drift_keys": []}
        hero.set_summary(summary)
        first_children = list(hero.summary_box.get_children())
        hero.set_summary(dict(summary))
        self.assertEqual(list(hero.summary_box.get_children()), first_children)
        hero.destroy()

    @_require_gtk
    def test_drafting_hero_compact_height_avoids_summary_clipping(self) -> None:
        prev_lang = i18n._language_override
        screen = Gdk.Screen.get_default()
        providers: list[Gtk.CssProvider] = []
        win = Gtk.Window()
        try:
            if screen is not None:
                for rel in ("style.css", "control_center.css"):
                    path = SHELL_DIR / rel
                    if path.is_file():
                        prov = Gtk.CssProvider()
                        prov.load_from_path(str(path))
                        Gtk.StyleContext.add_provider_for_screen(
                            screen, prov, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
                        )
                        providers.append(prov)
            win.get_style_context().add_class("glass-window")
            win.get_style_context().add_class("control-center-window")

            # Unshown pre-show_all compact baseline grows when summary_box is visible
            hero = drafting_widgets.DraftingHero("performance", compact=True)
            hero.set_summary(None)
            self.assertEqual(hero._canvas.get_size_request().height, 128)
            hero.set_summary({"bound": 8, "live": 4, "pref": 2, "drift": 2})
            self.assertGreaterEqual(hero._canvas.get_size_request().height, 152)

            win.add(hero)
            win.show_all()

            vpad = hero._COPY_PAD_TOP + hero._COPY_PAD_BOTTOM
            for lang in ("zh_CN", "en_US"):
                i18n.set_language(lang)
                for page_key in ("performance", "gaming", "network", "displays", "appearance", "wallpapers"):
                    hero.set_compact(True)
                    hero.set_page(page_key)
                    hero.set_summary({"bound": 12, "live": 6, "pref": 4, "drift": 2})
                    left_w = hero._copy_column_width(640)
                    min_h, nat_h = hero._copy_box.get_preferred_height_for_width(left_w)
                    req_h = hero._canvas.get_size_request().height
                    self.assertGreaterEqual(
                        req_h - vpad,
                        max(min_h, nat_h),
                        f"[{lang}] compact hero clipped on {page_key}: req_h={req_h}, copy=({min_h},{nat_h})",
                    )
                    self.assertGreaterEqual(req_h, 128)

                    # Hiding summary returns compact height to fit subtitle without bloat
                    hero.set_summary(None)
                    self.assertEqual(hero._canvas.get_size_request().height, 128)

            # Non-compact default remains 176px
            i18n.set_language("zh_CN")
            hero.set_compact(False)
            hero.set_page("performance")
            hero.set_summary({"bound": 12, "live": 6, "pref": 4, "drift": 2})
            self.assertEqual(hero._canvas.get_size_request().height, 176)

            # Destroying hero cancels any queued size-allocate idle callback
            hero._height_idle = 919
            removed: list[int] = []
            with mock.patch.object(drafting_widgets, "safe_source_remove", side_effect=removed.append):
                win.destroy()
            self.assertIn(919, removed)
        finally:
            if not win.in_destruction():
                win.destroy()
            if screen is not None:
                for prov in providers:
                    Gtk.StyleContext.remove_provider_for_screen(screen, prov)
            i18n.set_language(prev_lang)
            i18n.clear_cache()

    def test_drafting_pixbuf_cache_byte_budget(self) -> None:
        old_cache = drafting_widgets._PIXBUF_CACHE.copy()
        old_bytes = drafting_widgets._PIXBUF_CACHE_BYTES
        old_max_bytes = drafting_widgets._PIXBUF_CACHE_MAX_BYTES
        try:
            drafting_widgets._PIXBUF_CACHE.clear()
            drafting_widgets._PIXBUF_CACHE_BYTES = 0
            drafting_widgets._PIXBUF_CACHE_MAX_BYTES = 1024 * 20  # 20 KiB
            with tempfile.TemporaryDirectory() as tmp:
                img = pathlib.Path(tmp) / "tiny.png"
                pb = GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB, True, 8, 64, 64)
                pb.savev(str(img), "png", [], [])
                for w in (60, 61, 62):
                    drafting_widgets._load_cover_pixbuf(img, w, 64)
                self.assertLessEqual(
                    drafting_widgets._PIXBUF_CACHE_BYTES,
                    drafting_widgets._PIXBUF_CACHE_MAX_BYTES,
                )
        finally:
            drafting_widgets._PIXBUF_CACHE.clear()
            drafting_widgets._PIXBUF_CACHE.update(old_cache)
            drafting_widgets._PIXBUF_CACHE_BYTES = old_bytes
            drafting_widgets._PIXBUF_CACHE_MAX_BYTES = old_max_bytes

    @_require_gtk
    def test_display_canvas_edge_cases_and_dragging_reset(self) -> None:
        canvas = display_canvas.DisplayArrangeCanvas()
        canvas.set_outputs([{"name": "DP-1", "x": 0, "y": 0, "width": 1920, "height": 1080, "scale": None}])
        canvas._dragging = "DP-1"
        canvas.selected = "DP-1"
        # Tiny allocation returns early without error
        import cairo

        surf = cairo.ImageSurface(cairo.FORMAT_ARGB32, 4, 4)
        cr = cairo.Context(surf)
        with mock.patch.object(canvas, "get_allocated_width", return_value=4), mock.patch.object(
            canvas, "get_allocated_height", return_value=4
        ):
            self.assertFalse(canvas._on_draw(canvas, cr))

        # Removing dragged output clears _dragging & selected
        canvas.set_outputs([{"name": "HDMI-1", "x": 0, "y": 0, "width": 1280, "height": 720, "scale": 1.0}])
        self.assertIsNone(canvas._dragging)
        self.assertNotEqual(canvas.selected, "DP-1")

    @_require_gtk
    def test_command_palette_empty_state_and_focus_idle_cleanup(self) -> None:
        fake_panel = types.SimpleNamespace(
            select_page=lambda *_a: None,
            execute_palette_action=lambda *_a: None,
            get_allocated_width=lambda: 420,
        )
        palette = command_palette.CommandPalette(fake_panel)
        palette.entry.set_text("zzzz_definitely_no_match_9999")
        palette._filter()
        self.assertIsNone(palette.list.get_selected_row())
        self.assertTrue(palette.empty_label.get_visible())

        removed: list[int] = []
        with (
            mock.patch.object(command_palette.GLib, "idle_add", return_value=777),
            mock.patch.object(command_palette.GLib, "source_remove", side_effect=removed.append),
        ):
            palette.open()
            self.assertEqual(palette._focus_idle, 777)
            palette.close()
            self.assertIsNone(palette._focus_idle)
        self.assertIn(777, removed)
        palette.destroy()


class TestOverlaysAndIsland(unittest.TestCase):
    def test_polkit_verify_sender_fails_closed_when_bus_present(self) -> None:
        agent = object.__new__(polkit_agent.NativeSystemAgent)
        agent.bus = object()
        agent._polkit_owner = ""
        agent._get_name_owner = lambda _name: ""
        # Fail closed on unknown daemon owner when a real bus exists
        self.assertFalse(agent._verify_sender(":1.999", "org.freedesktop.PolicyKit1", "_polkit_owner"))

        # Matches expected owner
        agent._get_name_owner = lambda _name: ":1.42"
        self.assertTrue(agent._verify_sender(":1.42", "org.freedesktop.PolicyKit1", "_polkit_owner"))
        self.assertFalse(agent._verify_sender(":1.99", "org.freedesktop.PolicyKit1", "_polkit_owner"))

        # Empty sender or synthetic test double (bus is None) stays permissive
        self.assertTrue(agent._verify_sender("", "org.freedesktop.PolicyKit1", "_polkit_owner"))
        agent.bus = None
        self.assertTrue(agent._verify_sender(":1.99", "org.freedesktop.PolicyKit1", "_polkit_owner"))

    def test_polkit_watch_daemon_restarts_filters_arg0_and_unsubscribes_all(self) -> None:
        subs: list[str] = []
        unsubs: list[int] = []
        fake_bus = types.SimpleNamespace(
            signal_subscribe=lambda _s, _i, _m, _p, arg0, _f, _cb: (subs.append(arg0), len(subs) + 10)[1],
            signal_unsubscribe=lambda sid: unsubs.append(sid),
            unregister_object=lambda _oid: None,
        )
        agent = object.__new__(polkit_agent.NativeSystemAgent)
        agent.bus = fake_bus
        agent._name_watch_id = 0
        agent._name_watch_ids = []
        agent.active_polkit = {}
        agent.active_bluez = None
        agent.polkit_registered = False
        agent.polkit_subject = None
        agent.polkit_reg_id = 0
        agent.bluez_registered = False
        agent.bluez_reg_id = 0

        agent._watch_daemon_restarts()
        self.assertEqual(subs, ["org.freedesktop.PolicyKit1", "org.bluez"])
        self.assertEqual(agent._name_watch_ids, [11, 12])

        agent.stop()
        self.assertEqual(unsubs, [11, 12])

    def test_polkit_dialog_finish_cancels_focus_idle_and_bluez_accept_shows_error(self) -> None:
        dlg = object.__new__(polkit_agent.PolkitAuthDialog)
        dlg._finished = False
        dlg._focus_idle = 555
        dlg.entry = None
        dlg.window = None
        dlg.on_done = mock.Mock()
        with mock.patch.object(polkit_agent, "safe_source_remove") as mock_rm:
            dlg._finish(False, cancelled=True)
        mock_rm.assert_called_once_with(555)
        self.assertIsNone(dlg._focus_idle)
        dlg.on_done.assert_called_once_with(False, True, False, "")

        errors: list[str] = []
        bdlg = object.__new__(polkit_agent.BluezPromptDialog)
        bdlg._done = False
        bdlg.mode = "passkey"
        bdlg.entry = types.SimpleNamespace(get_text=lambda: "abc-not-digits")
        bdlg._show_error = errors.append
        bdlg._close_with_result = mock.Mock()
        bdlg.accept()
        self.assertEqual(len(errors), 1)
        bdlg._close_with_result.assert_not_called()

        bdlg.mode = "pin"
        bdlg.entry = types.SimpleNamespace(get_text=lambda: "x" * 20)
        bdlg.accept()
        self.assertEqual(len(errors), 2)
        bdlg._close_with_result.assert_not_called()

    def test_wl_read_until_sync_rejects_malformed_and_oversized_streams(self) -> None:
        # Malformed header size < 8
        s_client, s_server = socket.socketpair()
        try:
            s_server.sendall(struct.pack("<II", 1, (4 << 16) | 0))
            s_server.shutdown(socket.SHUT_WR)
            self.assertFalse(_ui_wl_paste._wl_read_until_sync(s_client, sync_oid=9))
        finally:
            s_client.close()
            s_server.close()

        # Oversized stream exceeding max_bytes
        s_client, s_server = socket.socketpair()
        try:
            s_server.sendall(b"\x00" * 1024)
            s_server.shutdown(socket.SHUT_WR)
            self.assertFalse(_ui_wl_paste._wl_read_until_sync(s_client, sync_oid=9, max_bytes=128))
        finally:
            s_client.close()
            s_server.close()

    def test_island_drain_socket_events_bounded_and_cleanup_resilient(self) -> None:
        s_recv, s_send = socket.socketpair(socket.AF_UNIX, socket.SOCK_DGRAM)
        s_recv.setblocking(False)
        try:
            q: queue.Queue = queue.Queue(maxsize=3)
            for i in range(6):
                s_send.send(f'{{"kind":"tick","i":{i}}}'.encode("utf-8"))
            island._drain_socket_events(s_recv, q, limit=10)
            self.assertLessEqual(q.qsize(), 3)
        finally:
            s_recv.close()
            s_send.close()

        closed: list[str] = []
        bad_stream = types.SimpleNamespace(close=mock.Mock(side_effect=OSError("boom")))
        good_worker = types.SimpleNamespace(
            close=lambda: closed.append("close_ok"),
            thread=types.SimpleNamespace(ident=123, join=lambda timeout=0: closed.append("worker_ok")),
        )
        bad_worker = types.SimpleNamespace(
            close=mock.Mock(side_effect=RuntimeError("close fail")),
            thread=types.SimpleNamespace(ident=456, join=mock.Mock(side_effect=RuntimeError("join fail"))),
        )
        pool = types.SimpleNamespace(shutdown=lambda wait=False, cancel_futures=True: closed.append("pool"))
        r_fd, w_fd = os.pipe()
        with tempfile.TemporaryDirectory() as tmp:
            p = pathlib.Path(tmp) / "sock"
            snap = pathlib.Path(tmp) / "snap.json"
            island._cleanup_bridge(
                stream=bad_stream,
                path=p,
                bound_ino=None,
                snapshot_path=snap,
                my_pid=os.getpid(),
                pool=pool,
                wake_fds=(r_fd, w_fd),
                workers=((bad_worker, 0.1), (good_worker, 0.1)),
            )
        self.assertIn("pool", closed)
        self.assertIn("close_ok", closed)
        self.assertIn("worker_ok", closed)

    def test_clipboard_window_cancels_idles_on_destroy_and_caches_query(self) -> None:
        win = types.SimpleNamespace(
            _alive=True,
            _batch_idle_id=101,
            _batch_gen=0,
            _batch_entries=[],
            _batch_offset=0,
            _pending_idles={202, 303},
            _idle_lock=threading.Lock(),
            pool=mock.Mock(),
            delete_pool=mock.Mock(),
            _cached_query=None,
            _cached_terms=(),
            search=types.SimpleNamespace(get_text=lambda: "  Hello   WORLD "),
        )
        win._cancel_batch_idle = types.MethodType(clipboard_menu.ClipboardWindow._cancel_batch_idle, win)

        terms1 = clipboard_menu.ClipboardWindow._query_terms(win)
        terms2 = clipboard_menu.ClipboardWindow._query_terms(win)
        self.assertEqual(terms1, ("hello", "world"))
        self.assertIs(terms1, terms2)

        win.search = types.SimpleNamespace(get_text=lambda: "foo")
        self.assertEqual(clipboard_menu.ClipboardWindow._query_terms(win), ("foo",))

        removed: list[int] = []
        with mock.patch.object(clipboard_menu, "safe_source_remove", side_effect=removed.append):
            clipboard_menu.ClipboardWindow._on_destroy(win)
        self.assertFalse(win._alive)
        self.assertIsNone(win._batch_idle_id)
        self.assertEqual(win._pending_idles, set())
        self.assertEqual(set(removed), {101, 202, 303})
        win.pool.shutdown.assert_called_once_with(wait=False, cancel_futures=True)
        win.delete_pool.shutdown.assert_called_once_with(wait=False, cancel_futures=False)


class TestShellCssDesignSystem(unittest.TestCase):
    def test_shell_css_files_parse_cleanly_in_gtk3_and_respect_line_limit(self) -> None:
        css_files = [
            SHELL_DIR / "style.css",
            SHELL_DIR / "control_center.css",
            *sorted((SHELL_DIR / "css").glob("*.css")),
        ]
        errors: list[str] = []
        for path in css_files:
            line_count = len(path.read_text(encoding="utf-8").splitlines())
            if path.parent.name == "css":
                self.assertLessEqual(line_count, 380, f"{path.name} exceeded 380-line budget ({line_count})")
            prov = Gtk.CssProvider()
            prov.connect(
                "parsing-error",
                lambda _p, sec, err, f=path: errors.append(f"{f.name}:{sec.get_start_line() + 1}: {err.message}"),
            )
            prov.load_from_path(str(path))

        prov_inline = Gtk.CssProvider()
        prov_inline.connect(
            "parsing-error",
            lambda _p, sec, err: errors.append(f"_CLIPBOARD_CSS:{sec.get_start_line() + 1}: {err.message}"),
        )
        prov_inline.load_from_data(clipboard_menu._CLIPBOARD_CSS)
        self.assertEqual(errors, [])

    def test_shell_css_files_parse_cleanly_in_gtk4(self) -> None:
        code = (
            "import ast, pathlib, sys, gi\n"
            "gi.require_version('Gtk', '4.0')\n"
            "from gi.repository import Gtk\n"
            f"shell = pathlib.Path({str(SHELL_DIR)!r})\n"
            "files = [shell / 'style.css', shell / 'control_center.css', *sorted((shell / 'css').glob('*.css'))]\n"
            "errs = []\n"
            "for f in files:\n"
            "    p = Gtk.CssProvider()\n"
            "    p.connect('parsing-error', lambda _p, s, e, path=f: errs.append(f'{path.name}:{s.get_start_location().lines+1}: {e.message}'))\n"
            "    p.load_from_path(str(f))\n"
            "tree = ast.parse((shell / 'clipboard_menu.py').read_text(encoding='utf-8'))\n"
            "raw = next(ast.literal_eval(n.value) for n in tree.body if isinstance(n, ast.Assign) and any(isinstance(t, ast.Name) and t.id == '_CLIPBOARD_CSS' for t in n.targets))\n"
            "pi = Gtk.CssProvider()\n"
            "pi.connect('parsing-error', lambda _p, s, e: errs.append(f'_CLIPBOARD_CSS:{s.get_start_location().lines+1}: {e.message}'))\n"
            "pi.load_from_string(raw.decode('utf-8'))\n"
            "if errs:\n"
            "    print('\\n'.join(errs), file=sys.stderr)\n"
            "    sys.exit(1)\n"
        )
        proc = subprocess.run([sys.executable, "-B", "-c", code], capture_output=True, text=True, check=False)
        self.assertEqual(proc.returncode, 0, msg=proc.stderr or proc.stdout)


if __name__ == "__main__":
    unittest.main()
