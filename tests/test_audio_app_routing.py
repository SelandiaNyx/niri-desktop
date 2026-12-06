"""Regression tests for per-application audio output/input device routing.

All tests run with isolated mocks and temporary XDG state directories; no live
PipeWire/PulseAudio server or Niri compositor state is ever mutated.
"""
from __future__ import annotations

import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest.mock import MagicMock, patch

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "niri/shell"))

import application_audio
import audio_backend
import audio_events
import i18n
import panel_audio


def _combo_rows(combo: Gtk.ComboBoxText) -> list[tuple[str, str]]:
    model = combo.get_model()
    if model is None:
        return []
    return [(row[1], row[0]) for row in model]


def _combo_ids(combo: Gtk.ComboBoxText) -> list[str]:
    return [row_id for row_id, _title in _combo_rows(combo)]


def _raw_sink(index: int, name: str, desc: str, *, state: str = "RUNNING",
              available: bool = True, props: dict | None = None) -> dict:
    return {
        "index": index,
        "name": name,
        "description": desc,
        "state": state,
        "mute": False,
        "volume": {"fl": {"value_percent": "60%"}},
        "active_port": "port0",
        "ports": [{"name": "port0", "description": desc, "available": available}],
        "properties": dict(props or {}),
    }


def _raw_source(index: int, name: str, desc: str, *, monitor_of=None, state: str = "SUSPENDED",
                available: bool = True, props: dict | None = None) -> dict:
    item = {
        "index": index,
        "name": name,
        "description": desc,
        "state": state,
        "mute": False,
        "volume": {"mono": {"value_percent": "80%"}},
        "active_port": "mic0",
        "ports": [{"name": "mic0", "description": desc, "available": available}],
        "properties": dict(props or {}),
    }
    if monitor_of is not None:
        item["monitor_of_sink"] = monitor_of
    return item


def _raw_stream(index: int, *, kind: str = "sink-input", device_idx: int = 1,
                app_name: str = "Firefox", binary: str = "firefox",
                app_id: str = "", pid: str | None = "2000",
                media: str = "Audio Stream", icon: str = "", serial: str = "500",
                volume: str = "75%", mute: bool = False, corked: bool = False) -> dict:
    props = {
        "application.name": app_name,
        "media.name": media,
        "object.serial": serial,
    }
    if binary:
        props["application.process.binary"] = binary
    if app_id:
        props["application.id"] = app_id
    if pid is not None:
        props["application.process.id"] = pid
    if icon:
        props["application.icon_name"] = icon
    dev_key = "sink" if kind == "sink-input" else "source"
    return {
        "index": index,
        dev_key: device_idx,
        "client": 10 + index,
        "corked": corked,
        "mute": mute,
        "has_volume": True,
        "volume_writable": True,
        "volume": {"fl": {"value_percent": volume}, "fr": {"value_percent": volume}},
        "properties": props,
    }


class _FakeAudioPanel(panel_audio.AudioPage):
    def __init__(self):
        self.panel_width = 1280
        self.alive = True
        self.mode = "control"
        self.pending: set[int] = set()
        self.jobs: list[tuple] = []
        self.feedback_messages: list[tuple[str, bool]] = []
        self.refresh_count = 0
        self.protected_widgets: list[Gtk.Widget] = []
        self.visible_page = "sound"

    def page_visible(self, name: str) -> bool:
        return self.visible_page == name

    def compact_label(self, text: str = "") -> Gtk.Label:
        return Gtk.Label(label=text, xalign=0)

    def card(self, parent, title: str | None = None) -> Gtk.Box:
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        if title:
            box.pack_start(Gtk.Label(label=title, xalign=0), False, False, 0)
        parent.pack_start(box, False, False, 0)
        return box

    def feedback(self, msg: str, error: bool = False) -> None:
        self.feedback_messages.append((str(msg), bool(error)))

    def protect_scroll_controls(self, widget: Gtk.Widget) -> None:
        self.protected_widgets.append(widget)

    def refresh_audio(self):
        self.refresh_count += 1

    def launch_external(self, *_args):
        pass

    def work(self, fn, on_ok=None, on_err=None, *, commit: bool = False):
        self.jobs.append((fn, on_ok, on_err, commit))

    def run_next_job(self):
        fn, on_ok, on_err, _commit = self.jobs.pop(0)
        try:
            res = fn()
        except Exception as err:
            if callable(on_err):
                on_err(str(err))
            return None
        if callable(on_ok):
            on_ok(res)
        return res


class StreamEnrichmentAndFilteringTests(unittest.TestCase):
    def setUp(self):
        i18n.set_language("en_US")
        self.addCleanup(i18n.set_language, None)

    def test_batched_read_state_stays_two_calls_and_enriches_sink_and_source_streams(self):
        bundle = {
            "sinks": [
                _raw_sink(61, "alsa_output.usb", "USB Headset"),
                _raw_sink(62, "alsa_output.hdmi", "HDMI Monitor"),
            ],
            "sources": [
                _raw_source(61, "alsa_output.usb.monitor", "Monitor of USB Headset", monitor_of=61, state="RUNNING"),
                _raw_source(71, "alsa_input.usb", "USB Mic"),
                _raw_source(72, "easyeffects_source", "EasyEffects Mic", props={"device.class": "filter"}),
            ],
            "cards": [],
            "sink_inputs": [
                _raw_stream(101, kind="sink-input", device_idx=62, app_name="Firefox",
                            binary="firefox", app_id="org.mozilla.firefox", pid="4100", media="YouTube"),
            ],
            "source_outputs": [
                _raw_stream(202, kind="source-output", device_idx=61, app_name="OBS",
                            binary="obs", app_id="com.obsproject.Studio", pid="4200", media="Desktop Audio"),
            ],
        }
        info = {"default_sink_name": "alsa_output.usb", "default_source_name": "alsa_input.usb"}
        calls: list[list[str]] = []

        def fake_run(argv, **_kw):
            calls.append(list(argv))
            payload = info if argv[-1] == "info" else bundle
            return subprocess.CompletedProcess(argv, 0, stdout=json.dumps(payload), stderr="")

        with patch.object(subprocess, "run", side_effect=fake_run):
            state = audio_backend.read_state(include_unavailable=False)

        self.assertEqual(len(calls), 2)
        # Normal view still hides monitor source
        self.assertEqual([s["name"] for s in state["sources"]], ["alsa_input.usb"])
        self.assertEqual(len(state["all_sources"]), 3)

        out_s = next(s for s in state["streams"] if s["kind"] == "sink-input")
        self.assertEqual(out_s["device_id"], 62)
        self.assertEqual(out_s["device_name"], "alsa_output.hdmi")
        self.assertEqual(out_s["device_description"], "HDMI Monitor")
        self.assertFalse(out_s["is_default_device"])
        self.assertEqual(out_s["pid"], 4100)
        self.assertEqual(out_s["app_id"], "org.mozilla.firefox")
        self.assertEqual(out_s["binary"], "firefox")
        self.assertEqual(out_s["app_key"], "org.mozilla.firefox")
        self.assertFalse(out_s["is_foreground"])

        # Recording stream attached to a hidden .monitor source STILL resolves full device name!
        in_s = next(s for s in state["streams"] if s["kind"] == "source-output")
        self.assertEqual(in_s["device_id"], 61)
        self.assertEqual(in_s["device_name"], "alsa_output.usb.monitor")
        self.assertEqual(in_s["device_kind"], "monitor")
        self.assertEqual(in_s["app_key"], "com.obsproject.studio")

    def test_selectable_devices_hides_monitors_unless_enabled_or_attached(self):
        all_sources = [
            {"name": "alsa_input.usb", "description": "USB Mic", "kind": "hardware", "available": True, "is_default": True},
            {"name": "easyeffects_src", "description": "EasyEffects Mic", "kind": "virtual", "available": True, "is_default": False},
            {"name": "alsa_output.usb.monitor", "description": "Monitor of USB", "kind": "monitor", "available": True, "is_default": False},
            {"name": "alsa_input.unplugged", "description": "Front Mic", "kind": "hardware", "available": False, "is_default": False},
            {"name": "auto_null", "description": "Dummy", "kind": "virtual", "available": True, "is_default": False},
        ]
        # Default picker: real mic + virtual mic, NO .monitor, NO unplugged, NO auto_null
        normal = audio_backend.selectable_devices(all_sources, kind="source")
        self.assertEqual([d["name"] for d in normal], ["alsa_input.usb", "easyeffects_src"])

        # Currently attached to .monitor -> keeps that .monitor visible with kind="monitor"
        attached = audio_backend.selectable_devices(
            all_sources, kind="source", current_device_name="alsa_output.usb.monitor"
        )
        self.assertIn("alsa_output.usb.monitor", [d["name"] for d in attached])

        # Advanced / include_monitors=True exposes .monitor
        adv = audio_backend.selectable_devices(all_sources, kind="source", include_monitors=True)
        self.assertIn("alsa_output.usb.monitor", [d["name"] for d in adv])

        # Unplugged pinned device gets synthesized offline placeholder
        pinned = audio_backend.selectable_devices(
            all_sources, kind="source", pinned_device_name="bluez_input.missing"
        )
        synth = next(d for d in pinned if d["name"] == "bluez_input.missing")
        self.assertTrue(synth["offline"])
        self.assertFalse(synth["available"])

    def test_normalize_app_key_skips_generic_wrappers_and_handles_cjk(self):
        # Waydroid on PipeWire reports application.process.binary="threaded-ml"
        self.assertEqual(
            audio_backend.normalize_app_key(binary="threaded-ml", name="Waydroid"),
            "waydroid",
        )
        self.assertEqual(
            audio_backend.normalize_app_key(binary="wine64-preloader", name="Cyberpunk 2077"),
            "cyberpunk-2077",
        )
        self.assertEqual(
            audio_backend.normalize_app_key(binary="/opt/game/Game.exe", name="Game"),
            "game",
        )
        cjk_key = audio_backend.normalize_app_key(name="网易云音乐")
        self.assertTrue(cjk_key.startswith("app-"))
        self.assertEqual(audio_backend.validate_app_key(cjk_key), cjk_key)
        self.assertEqual(cjk_key, audio_backend.normalize_app_key(name="网易云音乐"))


class ForegroundDetectionAndMatchingTests(unittest.TestCase):
    def test_missing_niri_socket_degrades_gracefully_with_zero_subprocesses(self):
        with patch.dict(os.environ, {"NIRI_SOCKET": ""}, clear=False), \
             patch.object(subprocess, "run") as run_mock:
            ctx = audio_backend.read_foreground_context()
        self.assertFalse(ctx["niri_available"])
        self.assertEqual(ctx["windows"], [])
        self.assertIsNone(ctx["foreground"])
        self.assertEqual(ctx["focus_status"], "unavailable")
        run_mock.assert_not_called()

    def test_excludes_control_center_and_picks_most_recent_desktop_window(self):
        raw_windows = [
            {
                "id": 10, "app_id": "org.selandia.Glass.control.d0", "title": "Control Center",
                "pid": 9999, "is_focused": True, "focus_timestamp": {"secs": 500, "nanos": 0},
            },
            {
                "id": 11, "app_id": "firefox", "title": "Docs",
                "pid": 3001, "is_focused": False, "focus_timestamp": {"secs": 420, "nanos": 10},
            },
            {
                "id": 12, "app_id": "cs2", "title": "Counter-Strike 2",
                "pid": 3002, "is_focused": False, "focus_timestamp": {"secs": 495, "nanos": 99},
            },
            {
                "id": 13, "app_id": "other-app", "title": "Self PID",
                "pid": os.getpid(), "is_focused": True, "focus_timestamp": {"secs": 600, "nanos": 0},
            },
        ]
        with patch.dict(os.environ, {"NIRI_SOCKET": "/tmp/fake-niri.sock"}, clear=False), \
             patch("niri_events.request", return_value=raw_windows), \
             patch.object(audio_backend, "_read_proc_ppid_and_comm", return_value=None):
            ctx = audio_backend.read_foreground_context()
        self.assertTrue(ctx["niri_available"])
        self.assertEqual([w["id"] for w in ctx["windows"]], [12, 11])
        self.assertEqual(ctx["foreground"]["app_id"], "cs2")
        self.assertEqual(ctx["focus_status"], "recent")

    def test_cli_fallback_when_ipc_raises(self):
        win_json = json.dumps({
            "id": 77, "app_id": "discord", "title": "Discord", "pid": 5555, "is_focused": True,
        })

        def fake_run(argv, **_kw):
            if argv[-1] == "windows":
                return subprocess.CompletedProcess(argv, 1, "", "unsupported")
            return subprocess.CompletedProcess(argv, 0, win_json, "")

        with patch.dict(os.environ, {"NIRI_SOCKET": "/tmp/fake-niri.sock"}, clear=False), \
             patch("niri_events.request", side_effect=OSError("no sock")), \
             patch.object(subprocess, "run", side_effect=fake_run), \
             patch.object(audio_backend, "_read_proc_ppid_and_comm", return_value=None):
            ctx = audio_backend.read_foreground_context()
        self.assertTrue(ctx["niri_available"])
        self.assertEqual(ctx["foreground"]["id"], 77)
        self.assertEqual(ctx["focus_status"], "focused")

    def test_pid_ancestor_chain_and_sandboxed_app_matching(self):
        # Process tree: systemd(100) -> chrome_main(2000) -> chrome_zygote(2010) -> chrome_audio(2020)
        #               systemd(100) -> unrelated_app(3000)
        proc_tree = {
            2020: (2010, "chrome"),
            2010: (2000, "chrome"),
            2000: (100, "chrome"),
            3000: (100, "mpvpaper"),
            100: (1, "systemd"),
        }
        chrome_win = {
            "id": 1, "app_id": "google-chrome", "title": "Music - Google Chrome",
            "pid": 2000, "binary": "chrome", "app_key": "google-chrome", "is_focused": True,
        }
        cs2_win = {
            "id": 2, "app_id": "cs2", "title": "Counter-Strike 2",
            "pid": 8000, "binary": "", "app_key": "cs2", "is_focused": False,
        }
        waydroid_win = {
            "id": 3, "app_id": "Waydroid", "title": "Waydroid",
            "pid": 9000, "binary": "", "app_key": "waydroid", "is_focused": False,
        }
        obs_win = {
            "id": 4, "app_id": "com.obsproject.Studio", "title": "OBS 30.2",
            "pid": 9500, "binary": "obs", "app_key": "com.obsproject.studio", "is_focused": False,
        }

        s_chrome = audio_backend._stream(
            _raw_stream(1, app_name="Google Chrome", binary="chrome", pid="2020"), "sink-input"
        )
        s_cs2 = audio_backend._stream(
            _raw_stream(2, app_name="cs2", binary="", pid=None, media="cs2"), "sink-input"
        )
        s_waydroid = audio_backend._stream(
            _raw_stream(3, app_name="Waydroid", binary="threaded-ml", pid="93"), "sink-input"
        )
        s_obs = audio_backend._stream(
            _raw_stream(4, kind="source-output", app_name="OBS", binary="obs", pid="9501"), "source-output"
        )
        s_wallpaper = audio_backend._stream(
            _raw_stream(5, app_name="mpv", binary="mpvpaper", pid="3000"), "sink-input"
        )

        orig_chrome = dict(s_chrome)
        with patch.object(audio_backend, "_read_proc_ppid_and_comm", side_effect=lambda p: proc_tree.get(p)):
            self.assertEqual(audio_backend.match_stream_to_window(s_chrome, chrome_win), 90)
            self.assertEqual(audio_backend.match_stream_to_window(s_wallpaper, chrome_win), 0)
            annotated = audio_backend.annotate_streams(
                [s_chrome, s_cs2, s_waydroid, s_obs, s_wallpaper],
                [chrome_win, cs2_win, waydroid_win, obs_win],
                foreground=chrome_win,
            )

        # Input dicts must not be mutated
        self.assertEqual(s_chrome, orig_chrome)
        by_idx = {s["index"]: s for s in annotated}
        self.assertTrue(by_idx[1]["is_foreground"])
        self.assertEqual(by_idx[1]["matched_window_id"], 1)
        self.assertFalse(by_idx[2]["is_foreground"])
        self.assertEqual(by_idx[2]["matched_window_id"], 2)
        self.assertEqual(by_idx[3]["matched_window_id"], 3)
        self.assertEqual(by_idx[4]["matched_window_id"], 4)
        self.assertIsNone(by_idx[5]["matched_window_id"])
        self.assertFalse(by_idx[5]["is_foreground"])


class LiveRoutingAndValidationTests(unittest.TestCase):
    def setUp(self):
        i18n.set_language("en_US")
        self.addCleanup(i18n.set_language, None)

    def test_move_sink_input_and_source_output_use_double_dash_and_default_resolution(self):
        with patch.object(audio_backend, "_run", side_effect=["", "alsa_output.default", "", "", "alsa_input.default", ""]) as run:
            self.assertEqual(audio_backend.move_sink_input(42, "alsa_output.hdmi"), "alsa_output.hdmi")
            self.assertEqual(audio_backend.move_sink_input(42, None), "alsa_output.default")
            self.assertEqual(audio_backend.move_source_output("19", "alsa_input.usb"), "alsa_input.usb")
            self.assertEqual(audio_backend.move_source_output(19, "@DEFAULT_SOURCE@"), "alsa_input.default")

        self.assertEqual(
            [c.args for c in run.call_args_list],
            [
                ("--", "move-sink-input", "42", "alsa_output.hdmi"),
                ("get-default-sink",),
                ("--", "move-sink-input", "42", "alsa_output.default"),
                ("--", "move-source-output", "19", "alsa_input.usb"),
                ("get-default-source",),
                ("--", "move-source-output", "19", "alsa_input.default"),
            ],
        )

    def test_move_rejects_invalid_ids_and_device_names_and_empty_default(self):
        with patch.object(audio_backend, "_run") as run:
            for bad_id in (-1, True, False, "--help", "12;rm", "abc", "", None):
                with self.assertRaises(ValueError):
                    audio_backend.move_sink_input(bad_id, "sink0")
                with self.assertRaises(ValueError):
                    audio_backend.move_source_output(bad_id, "src0")
            for bad_dev in ("--flag", "-s", "bad\nname", "bad\x7f", "   ", True):
                with self.assertRaises(ValueError):
                    audio_backend.move_sink_input(1, bad_dev)
                with self.assertRaises(ValueError):
                    audio_backend.move_source_output(1, bad_dev)
            run.assert_not_called()

        with patch.object(audio_backend, "_run", return_value=""):
            with self.assertRaisesRegex(RuntimeError, "No default output"):
                audio_backend.move_sink_input(1, None)
            with self.assertRaisesRegex(RuntimeError, "No default input"):
                audio_backend.move_source_output(1, None)

    def test_move_verifies_stream_identity_against_reuse(self):
        raw = _raw_stream(7, serial="100")
        stream = audio_backend._stream(raw, "sink-input")
        reused = _raw_stream(7, serial="999")
        with patch.object(audio_backend, "_list", return_value=[reused]), \
             patch.object(audio_backend, "_run") as run:
            with self.assertRaisesRegex(RuntimeError, "ended or changed"):
                audio_backend.move_sink_input(7, "alsa_output.hdmi", stream=stream)
            run.assert_not_called()

    def test_set_app_devices_preconfigures_idle_app_and_resets_active_app(self):
        with tempfile.TemporaryDirectory(prefix="selandia-audio-app-") as tmp:
            with patch.dict(os.environ, {"XDG_STATE_HOME": tmp}, clear=False):
                # 1. Idle app (0 active streams) with remember=True saves rule cleanly
                with patch.object(audio_backend, "_list", return_value=[]), \
                     patch.object(audio_backend, "_run") as run:
                    res = audio_backend.set_app_output_device(
                        "discord", "alsa_output.usb", label="Discord", remember=True
                    )
                    res_in = audio_backend.set_app_input_device(
                        "discord", "alsa_input.usb", label="Discord", remember=True
                    )
                self.assertEqual(res["moved"], 0)
                self.assertTrue(res["remembered"])
                self.assertEqual(res_in["moved"], 0)
                run.assert_not_called()
                routes = audio_backend.load_app_routes()
                self.assertEqual(routes["discord"]["output_sink"], "alsa_output.usb")
                self.assertEqual(routes["discord"]["input_source"], "alsa_input.usb")

                # 2. Reset moves active playback + recording back to defaults and deletes rule
                raw_out = _raw_stream(11, kind="sink-input", app_name="Discord", binary="discord")
                raw_in = _raw_stream(22, kind="source-output", app_name="Discord", binary="discord")
                with patch.object(audio_backend, "_list", side_effect=lambda k: [raw_out] if k == "sink-inputs" else [raw_in]), \
                     patch.object(audio_backend, "_run", side_effect=lambda *a: "def_sink" if a == ("get-default-sink",) else ("def_src" if a == ("get-default-source",) else "")) as run:
                    reset = audio_backend.reset_app_devices("discord", clear_rule=True)
                self.assertEqual(reset["moved_output"], 1)
                self.assertEqual(reset["moved_input"], 1)
                self.assertEqual(reset["errors"], [])
                self.assertEqual(audio_backend.load_app_routes(), {})
                self.assertIn(("--", "move-sink-input", "11", "def_sink"), [c.args for c in run.call_args_list])
                self.assertIn(("--", "move-source-output", "22", "def_src"), [c.args for c in run.call_args_list])


class PersistentRoutesAndApplyTests(unittest.TestCase):
    def setUp(self):
        i18n.set_language("en_US")
        self.addCleanup(i18n.set_language, None)

    def test_atomic_roundtrip_permissions_and_auto_delete_when_empty(self):
        with tempfile.TemporaryDirectory(prefix="selandia-routes-") as tmp:
            with patch.dict(os.environ, {"XDG_STATE_HOME": tmp}, clear=False):
                path = audio_backend.app_routes_path()
                self.assertEqual(path, Path(tmp) / "selandia" / "audio-app-routes.json")
                self.assertEqual(audio_backend.load_app_routes(), {})

                audio_backend.save_app_route("firefox", output_sink="alsa_output.hdmi", label="Firefox")
                self.assertTrue(path.is_file())
                self.assertEqual(stat.S_IMODE(path.lstat().st_mode), 0o600)

                # Adding input preserves existing output pin
                audio_backend.save_app_route("firefox", input_source="alsa_input.usb")
                loaded = audio_backend.load_app_routes()
                self.assertEqual(loaded["firefox"]["output_sink"], "alsa_output.hdmi")
                self.assertEqual(loaded["firefox"]["input_source"], "alsa_input.usb")
                self.assertEqual(loaded["firefox"]["label"], "Firefox")

                # Clearing output keeps input; clearing input removes rule completely
                audio_backend.save_app_route("firefox", output_sink="")
                self.assertIn("firefox", audio_backend.load_app_routes())
                audio_backend.save_app_route("firefox", input_source="")
                self.assertEqual(audio_backend.load_app_routes(), {})

    def test_rejects_symlinks_invalid_keys_corrupt_and_oversized_files(self):
        with tempfile.TemporaryDirectory(prefix="selandia-routes-sec-") as tmp:
            state_dir = Path(tmp) / "state"
            secret = Path(tmp) / "secret.json"
            secret.write_text('{"version": 1, "routes": {"evil": {"output_sink": "s1"}}}', encoding="utf-8")
            with patch.dict(os.environ, {"XDG_STATE_HOME": str(state_dir)}, clear=False):
                # Invalid keys rejected
                for bad_key in ("", "../escape", "a..b", "-flag", "has space", "x" * 129, "UPPER"):
                    with self.assertRaises(ValueError):
                        audio_backend.save_app_route(bad_key, output_sink="s1")

                # Symlinked routes file
                sel_dir = state_dir / "selandia"
                sel_dir.mkdir(parents=True)
                routes_file = sel_dir / "audio-app-routes.json"
                routes_file.symlink_to(secret)
                self.assertEqual(audio_backend.load_app_routes(), {})
                with self.assertRaises(OSError):
                    audio_backend.save_app_route("firefox", output_sink="s1")
                with self.assertRaises(OSError):
                    audio_backend.delete_app_route("firefox")
                # Secret untouched
                self.assertIn("evil", secret.read_text(encoding="utf-8"))
                routes_file.unlink()

                # Corrupt JSON safely returns {}
                routes_file.write_text("{broken json", encoding="utf-8")
                self.assertEqual(audio_backend.load_app_routes(), {})

                # Oversized file safely returns {}
                routes_file.write_text(" " * (audio_backend._MAX_ROUTES_BYTES + 10), encoding="utf-8")
                self.assertEqual(audio_backend.load_app_routes(), {})
                routes_file.unlink()

                # Symlinked parent directory rejected
                sel_dir.rmdir()
                outside_dir = Path(tmp) / "outside_dir"
                outside_dir.mkdir()
                sel_dir.symlink_to(outside_dir)
                self.assertEqual(audio_backend.load_app_routes(), {})
                with self.assertRaises(OSError):
                    audio_backend.save_app_route("firefox", output_sink="s1")

    def test_apply_saved_routes_moves_pinned_skips_unplugged_unpinned_and_overrides(self):
        state = {
            "all_sinks": [
                {"name": "sink_def", "description": "Default", "available": True},
                {"name": "sink_usb", "description": "USB DAC", "available": True},
                {"name": "sink_unplugged", "description": "HDMI", "available": False},
            ],
            "all_sources": [
                {"name": "mic_def", "description": "Built-in", "available": True},
                {"name": "mic_usb", "description": "USB Mic", "available": True},
            ],
            "streams": [
                # Needs output move to sink_usb
                {
                    "kind": "sink-input", "index": 1, "identity": [1, "1"], "name": "Firefox",
                    "app_key": "firefox", "app_id": "org.mozilla.firefox", "binary": "firefox",
                    "device_name": "sink_def",
                },
                # Already on target sink_usb -> skip
                {
                    "kind": "sink-input", "index": 2, "identity": [2, "2"], "name": "Firefox",
                    "app_key": "firefox", "app_id": "org.mozilla.firefox", "binary": "firefox",
                    "device_name": "sink_usb",
                },
                # Pinned to unplugged HDMI -> skip gracefully
                {
                    "kind": "sink-input", "index": 3, "identity": [3, "3"], "name": "VLC",
                    "app_key": "vlc", "app_id": "", "binary": "vlc", "device_name": "sink_def",
                },
                # Unpinned stream -> untouched
                {
                    "kind": "sink-input", "index": 4, "identity": [4, "4"], "name": "Spotify",
                    "app_key": "spotify", "app_id": "", "binary": "spotify", "device_name": "sink_def",
                },
                # Recording stream pinned to mic_usb -> move
                {
                    "kind": "source-output", "index": 5, "identity": [5, "5"], "name": "OBS",
                    "app_key": "obs", "app_id": "com.obsproject.Studio", "binary": "obs",
                    "device_name": "mic_def",
                },
                # Manually overridden stream -> skip
                {
                    "kind": "sink-input", "index": 6, "identity": [6, "6"], "name": "Firefox",
                    "app_key": "firefox", "app_id": "org.mozilla.firefox", "binary": "firefox",
                    "device_name": "sink_def",
                },
            ],
        }
        routes = {
            "firefox": {"output_sink": "sink_usb", "input_source": "", "label": "Firefox", "aliases": []},
            "vlc": {"output_sink": "sink_unplugged", "input_source": "", "label": "VLC", "aliases": []},
            "com.obsproject.studio": {"output_sink": "", "input_source": "mic_usb", "label": "OBS", "aliases": []},
        }

        # Empty rules -> zero subprocesses
        with patch.object(audio_backend, "_run") as run:
            empty = audio_backend.apply_saved_routes(state, routes={})
        self.assertEqual(empty, {"moved": [], "skipped": [], "errors": []})
        run.assert_not_called()

        with patch.object(audio_backend, "_run") as run:
            res = audio_backend.apply_saved_routes(
                state,
                routes=routes,
                skip_stream_keys={("sink-input", 6, (6, "6"))},
            )
        self.assertEqual(
            [c.args for c in run.call_args_list],
            [
                ("--", "move-sink-input", "1", "sink_usb"),
                ("--", "move-source-output", "5", "mic_usb"),
            ],
        )
        self.assertEqual(len(res["moved"]), 2)
        reasons = {s["index"]: s["reason"] for s in res["skipped"]}
        self.assertEqual(reasons[2], "already_routed")
        self.assertEqual(reasons[3], "device_offline")
        self.assertEqual(reasons[6], "manual_override")
        self.assertNotIn(4, reasons)
        self.assertEqual(res["errors"], [])


class AudioEventsStreamMetadataTests(unittest.TestCase):
    def test_stream_changed_and_on_event_callback(self):
        seen: list[tuple[str, str, int]] = []

        class _Stream:
            def __init__(self, data: bytes):
                self._blocks = [data]

            def read1(self, _n):
                return self._blocks.pop(0) if self._blocks else b""

        class _Child:
            def __init__(self, data: bytes):
                self.stdout = _Stream(data)

            def poll(self):
                return None

        changes = audio_events.AudioChanges(
            threading.Event(),
            facilities=("sink", "source", "sink-input", "source-output"),
            on_event=lambda a, f, i: seen.append((a, f, i)),
        )
        changes.changed.clear()
        self.assertFalse(changes.stream_changed.is_set())
        payload = (
            b"Event 'change' on sink #1\n"
            b"Event 'new' on sink-input #42\n"
            b"Event 'remove' on source-output #9\n"
        )
        with patch.object(audio_events.select, "select", lambda r, w, e, _t: (r, w, e)):
            changes.read(_Child(payload))
        self.assertTrue(changes.changed.is_set())
        self.assertTrue(changes.stream_changed.is_set())
        self.assertEqual(changes.last_event, ("remove", "source-output", 9))
        self.assertEqual(seen, [
            ("change", "sink", 1),
            ("new", "sink-input", 42),
            ("remove", "source-output", 9),
        ])


class FrontendRoutingUITests(unittest.TestCase):
    def setUp(self):
        i18n.set_language("zh_CN")
        self.addCleanup(i18n.set_language, None)

    def _sample_state(self):
        sinks = [
            {"index": 1, "name": "alsa_output.usb", "description": "USB 耳机", "kind": "hardware", "available": True, "availability": "available", "is_default": True, "volume": 50.0, "mute": False, "ports": [], "active_port": ""},
            {"index": 2, "name": "alsa_output.hdmi", "description": "HDMI 显示器", "kind": "hardware", "available": True, "availability": "available", "is_default": False, "volume": 70.0, "mute": False, "ports": [], "active_port": ""},
        ]
        all_sources = [
            {"index": 10, "name": "alsa_input.usb", "description": "USB 麦克风", "kind": "hardware", "available": True, "availability": "available", "is_default": True, "volume": 80.0, "mute": False, "ports": [], "active_port": ""},
            {"index": 11, "name": "alsa_input.pci", "description": "主板麦克风", "kind": "hardware", "available": True, "availability": "available", "is_default": False, "volume": 65.0, "mute": False, "ports": [], "active_port": ""},
            {"index": 1, "name": "alsa_output.usb.monitor", "description": "USB 耳机监听", "kind": "monitor", "available": True, "availability": "available", "is_default": False, "volume": 100.0, "mute": False, "ports": [], "active_port": ""},
        ]
        windows = [
            {"id": 100, "app_id": "cs2", "title": "Counter-Strike 2", "pid": 5000, "binary": "cs2", "is_focused": True, "focus_timestamp": (200, 0), "app_key": "cs2", "label": "CS2 — Counter-Strike 2"},
            {"id": 101, "app_id": "discord", "title": "Discord", "pid": 6000, "binary": "discord", "is_focused": False, "focus_timestamp": (150, 0), "app_key": "discord", "label": "Discord"},
            {"id": 102, "app_id": "discord", "title": "Discord Popout", "pid": 6000, "binary": "discord", "is_focused": False, "focus_timestamp": (140, 0), "app_key": "discord", "label": "Discord — Popout"},
        ]
        streams = [
            audio_backend._stream(_raw_stream(1, kind="sink-input", device_idx=1, app_name="Spotify", binary="spotify", pid="7000", media="Lo-fi"), "sink-input"),
            audio_backend._stream(_raw_stream(2, kind="sink-input", device_idx=2, app_name="cs2", binary="", pid=None, media="cs2"), "sink-input"),
            audio_backend._stream(_raw_stream(3, kind="source-output", device_idx=11, app_name="Discord", binary="discord", pid="6000", media="Voice"), "source-output"),
        ]
        audio_backend._enrich_stream_devices(streams, sinks, all_sources, "alsa_output.usb", "alsa_input.usb")
        rules = {
            "cs2": {"output_sink": "alsa_output.hdmi", "input_source": "", "label": "CS2", "aliases": []},
            "obs": {"output_sink": "alsa_output.missing", "input_source": "alsa_input.usb", "label": "OBS", "aliases": []},
        }
        return {
            "sinks": sinks,
            "sources": all_sources[:2],
            "all_sinks": sinks,
            "all_sources": all_sources,
            "cards": [],
            "default_sink": "alsa_output.usb",
            "default_source": "alsa_input.usb",
            "streams": streams,
            "stream_errors": [],
            "hidden_counts": {"sinks": 0, "sources": 1},
            "pro_audio_cards": [],
            "windows": windows,
            "foreground": windows[0],
            "focus_status": "focused",
            "rules": rules,
        }

    def test_sound_page_renders_foreground_streams_rules_without_reentrant_writes(self):
        panel = _FakeAudioPanel()
        with tempfile.TemporaryDirectory(prefix="selandia-ui-audio-") as tmp:
            with patch.dict(os.environ, {"XDG_STATE_HOME": tmp}, clear=False):
                entry = panel._build_sound()
                self.addCleanup(entry.widget.destroy)
                state = self._sample_state()
                panel.apply_audio(state)

                # Zero re-entrant panel.work calls during programmatic sync!
                self.assertEqual(panel.jobs, [])

                app_ui = panel.application_audio
                # Foreground quick card detects cs2 (deduped Discord shows once)
                self.assertEqual(app_ui.fg_window_combo.get_active_id(), "cs2")
                self.assertEqual(_combo_ids(app_ui.fg_window_combo), ["cs2", "discord", "spotify"])
                self.assertEqual(app_ui.fg_badge.get_text(), "当前前台")
                self.assertEqual(app_ui.fg_output_combo.get_active_id(), "alsa_output.hdmi")
                self.assertTrue(app_ui.fg_remember.get_active())

                # Monitor loopback is hidden in mic combo by default
                self.assertNotIn("alsa_output.usb.monitor", _combo_ids(app_ui.fg_input_combo))
                self.assertEqual(
                    _combo_ids(app_ui.fg_input_combo),
                    ["", "alsa_input.usb", "alsa_input.pci"],
                )

                # Playback stream list puts foreground stream (cs2) FIRST with .foreground class
                out_children = app_ui.output_rows.get_children()
                self.assertEqual(len(out_children), 2)
                self.assertTrue(out_children[0].get_style_context().has_class("foreground"))
                self.assertFalse(out_children[1].get_style_context().has_class("foreground"))
                self.assertFalse(app_ui.output_empty.get_visible())

                # Recording stream list has Discord mic stream
                in_children = app_ui.input_rows.get_children()
                self.assertEqual(len(in_children), 1)
                self.assertFalse(app_ui.input_empty.get_visible())

                # Saved rules show live online/disconnected badges
                self.assertEqual(set(app_ui.rule_entries.keys()), {"cs2", "obs"})
                self.assertIn("在线", app_ui.rule_entries["cs2"]["out_badge"].get_text())
                self.assertIn("已断开", app_ui.rule_entries["obs"]["out_badge"].get_text())
                self.assertIn("在线", app_ui.rule_entries["obs"]["in_badge"].get_text())

                # Switching a stream's output dropdown dispatches move_sink_input asynchronously
                spotify_key = next(k for k in app_ui.entries if app_ui.entries[k]["stream"]["name"] == "Spotify")
                app_ui.entries[spotify_key]["device_combo"].set_active_id("alsa_output.hdmi")
                self.assertEqual(len(panel.jobs), 1)
                with patch.object(audio_backend, "move_sink_input", return_value="alsa_output.hdmi") as mv:
                    panel.run_next_job()
                mv.assert_called_once()
                self.assertEqual(mv.call_args.args[:2], (1, "alsa_output.hdmi"))
                self.assertIn(spotify_key, panel._audio_manual_overrides)

                # Recording stream input mute/device change uses move_source_output
                discord_key = next(k for k in app_ui.entries if app_ui.entries[k]["stream"]["name"] == "Discord")
                app_ui.entries[discord_key]["device_combo"].set_active_id("alsa_input.usb")
                self.assertEqual(len(panel.jobs), 1)
                with patch.object(audio_backend, "move_source_output", return_value="alsa_input.usb") as mv_in:
                    panel.run_next_job()
                mv_in.assert_called_once()
                self.assertEqual(mv_in.call_args.args[:2], (3, "alsa_input.usb"))

                # Empty recording state appears cleanly when no capture streams remain
                state_no_in = dict(state, streams=[s for s in state["streams"] if s["kind"] == "sink-input"])
                panel.apply_audio(state_no_in)
                self.assertTrue(app_ui.input_empty.get_visible())

    def test_open_app_routing_popup_defers_apply_audio(self):
        panel = _FakeAudioPanel()
        with tempfile.TemporaryDirectory(prefix="selandia-ui-popup-") as tmp:
            with patch.dict(os.environ, {"XDG_STATE_HOME": tmp}, clear=False):
                entry = panel._build_sound()
                self.addCleanup(entry.widget.destroy)
                state1 = self._sample_state()
                panel.apply_audio(state1)
                state2 = dict(state1, default_sink="alsa_output.hdmi")
                with patch.object(panel.application_audio, "has_open_popup", return_value=True):
                    panel.apply_audio(state2)
                self.assertIs(panel.audio_deferred_state, state2)
                self.assertEqual(panel.audio_state["default_sink"], "alsa_output.usb")

    def test_idle_foreground_window_draft_and_remember_save_rule(self):
        panel = _FakeAudioPanel()
        with tempfile.TemporaryDirectory(prefix="selandia-ui-idle-") as tmp:
            with patch.dict(os.environ, {"XDG_STATE_HOME": tmp}, clear=False):
                entry = panel._build_sound()
                self.addCleanup(entry.widget.destroy)
                state = self._sample_state()
                state["streams"] = []
                state["rules"] = {}
                panel.apply_audio(state)

                app_ui = panel.application_audio
                # Select output device while Remember is OFF on idle app -> stays in draft, no crash
                app_ui.fg_output_combo.set_active_id("alsa_output.hdmi")
                self.assertEqual(panel.jobs, [])
                self.assertEqual(app_ui.fg_output_combo.get_active_id(), "alsa_output.hdmi")

                # Toggle Remember ON -> saves rule to disk!
                app_ui.fg_remember.set_active(True)
                self.assertEqual(len(panel.jobs), 1)
                with patch.object(audio_backend, "apply_saved_routes", return_value={"moved": [], "skipped": [], "errors": []}):
                    panel.run_next_job()
                saved = audio_backend.load_app_routes()
                self.assertEqual(saved["cs2"]["output_sink"], "alsa_output.hdmi")

    def test_max_route_entries_cap_and_rule_edit_delete_and_stream_pin(self):
        with tempfile.TemporaryDirectory(prefix="selandia-ui-rules-") as tmp:
            with patch.dict(os.environ, {"XDG_STATE_HOME": tmp}, clear=False):
                # Enforce _MAX_ROUTE_ENTRIES cap
                with patch.object(audio_backend, "_MAX_ROUTE_ENTRIES", 2):
                    audio_backend.save_app_route("app-one", output_sink="s1")
                    audio_backend.save_app_route("app-two", output_sink="s1")
                    # Updating existing key still succeeds
                    audio_backend.save_app_route("app-one", output_sink="s2")
                    with self.assertRaises(ValueError):
                        audio_backend.save_app_route("app-three", output_sink="s1")

                # Reset to clean UI rule workflow
                audio_backend.delete_app_route("app-one")
                audio_backend.delete_app_route("app-two")
                audio_backend.save_app_route("cs2", output_sink="alsa_output.hdmi", label="CS2")

                panel = _FakeAudioPanel()
                entry = panel._build_sound()
                self.addCleanup(entry.widget.destroy)
                state = self._sample_state()
                state["rules"] = audio_backend.load_app_routes()
                panel.apply_audio(state)
                app_ui = panel.application_audio

                # Pin Spotify output stream -> writes persistent rule
                spotify_key = next(k for k in app_ui.entries if app_ui.entries[k]["stream"]["name"] == "Spotify")
                app_ui.entries[spotify_key]["pin"].set_active(True)
                self.assertEqual(len(panel.jobs), 1)
                panel.run_next_job()
                self.assertEqual(audio_backend.load_app_routes()["spotify"]["output_sink"], "alsa_output.usb")

                # Edit saved rule inline -> updates input_source and re-applies
                app_ui.rule_entries["cs2"]["input_combo"].set_active_id("alsa_input.pci")
                self.assertEqual(len(panel.jobs), 1)
                with patch.object(audio_backend, "apply_saved_routes", return_value={"moved": [], "skipped": [], "errors": []}) as ap:
                    panel.run_next_job()
                ap.assert_called_once()
                self.assertEqual(audio_backend.load_app_routes()["cs2"]["input_source"], "alsa_input.pci")

                # Delete saved rule
                app_ui.rule_entries["cs2"]["delete_btn"].clicked()
                self.assertEqual(len(panel.jobs), 1)
                panel.run_next_job()
                self.assertNotIn("cs2", audio_backend.load_app_routes())

                # Foreground reset button moves streams to default and clears rule
                audio_backend.save_app_route("cs2", output_sink="alsa_output.hdmi", label="CS2")
                state["rules"] = audio_backend.load_app_routes()
                panel.apply_audio(state)
                app_ui.fg_reset_btn.clicked()
                self.assertEqual(len(panel.jobs), 1)
                with patch.object(audio_backend, "reset_app_devices", return_value={"moved_output": 1, "moved_input": 0, "errors": []}) as rst:
                    panel.run_next_job()
                rst.assert_called_once()
                self.assertEqual(rst.call_args.args[0], "cs2")

    def test_attached_monitor_source_shown_and_labeled_in_recording_stream_combo(self):
        panel = _FakeAudioPanel()
        with tempfile.TemporaryDirectory(prefix="selandia-ui-mon-") as tmp:
            with patch.dict(os.environ, {"XDG_STATE_HOME": tmp}, clear=False):
                entry = panel._build_sound()
                self.addCleanup(entry.widget.destroy)
                state = self._sample_state()
                mon_stream = audio_backend._stream(
                    _raw_stream(9, kind="source-output", device_idx=1, app_name="OBS", binary="obs", pid="8888", media="Capture"),
                    "source-output",
                )
                audio_backend._enrich_stream_devices([mon_stream], state["all_sinks"], state["all_sources"], "alsa_output.usb", "alsa_input.usb")
                state["streams"].append(mon_stream)
                panel.apply_audio(state)
                app_ui = panel.application_audio
                obs_key = next(k for k in app_ui.entries if app_ui.entries[k]["stream"]["name"] == "OBS")
                rows = dict(_combo_rows(app_ui.entries[obs_key]["device_combo"]))
                self.assertIn("alsa_output.usb.monitor", rows)
                self.assertIn("回录", rows["alsa_output.usb.monitor"])

    def test_refresh_audio_auto_applies_saved_routes_and_respects_manual_override(self):
        panel = _FakeAudioPanel()
        # Use real AudioPage.refresh_audio bound on this panel
        with tempfile.TemporaryDirectory(prefix="selandia-ui-auto-") as tmp:
            with patch.dict(os.environ, {"XDG_STATE_HOME": tmp}, clear=False):
                audio_backend.save_app_route("spotify", output_sink="alsa_output.hdmi", label="Spotify")
                entry = panel._build_sound()
                self.addCleanup(entry.widget.destroy)
                fake_changes = MagicMock()
                fake_changes.changed = threading.Event()
                fake_changes.stream_changed = threading.Event()
                panel.audio_changes = fake_changes

                state1 = self._sample_state()
                # Remove inline windows/rules overrides so refresh_audio's routing context is used
                del state1["windows"], state1["foreground"], state1["focus_status"], state1["rules"]
                fg_ctx = {"niri_available": True, "windows": [], "foreground": None, "focus_status": "none"}
                with patch.object(audio_backend, "read_state", return_value=state1), \
                     patch.object(audio_backend, "read_foreground_context", return_value=fg_ctx), \
                     patch.object(audio_backend, "_run", return_value="") as run_mock:
                    panel_audio.AudioPage.refresh_audio(panel)
                    self.assertEqual(len(panel.jobs), 1)
                    panel.run_next_job()

                # Spotify stream (#1) was auto-routed from default usb to hdmi
                run_mock.assert_called_once_with("--", "move-sink-input", "1", "alsa_output.hdmi")
                sp_stream = next(s for s in panel.audio_state["streams"] if s["index"] == 1)
                self.assertEqual(sp_stream["device_name"], "alsa_output.hdmi")

                # Now simulate user manually moving #1 back to usb -> must NOT auto-revert on refresh!
                sp_key = ("sink-input", 1, tuple(sp_stream["identity"]))
                panel.mark_audio_manual_override(sp_key)
                state2 = self._sample_state()
                del state2["windows"], state2["foreground"], state2["focus_status"], state2["rules"]
                with patch.object(audio_backend, "read_state", return_value=state2), \
                     patch.object(audio_backend, "read_foreground_context", return_value=fg_ctx), \
                     patch.object(audio_backend, "_run", return_value="") as run_mock2:
                    panel_audio.AudioPage.refresh_audio(panel)
                    panel.run_next_job()
                run_mock2.assert_not_called()

    def test_scoped_css_validates_in_both_gtk3_and_gtk4(self):
        css = panel_audio.AUDIO_ROUTING_CSS
        # GTK 3.0 in-process
        errs3: list[str] = []
        p3 = Gtk.CssProvider()
        p3.connect("parsing-error", lambda _p, _s, e: errs3.append(e.message))
        p3.load_from_data(css.encode("utf-8"))
        self.assertEqual(errs3, [])

        # GTK 4.0 in subprocess (gi disallows loading both 3.0 and 4.0 in one process)
        script = (
            "import sys, gi\n"
            "gi.require_version('Gtk', '4.0')\n"
            "from gi.repository import Gtk\n"
            "errs = []\n"
            "p = Gtk.CssProvider()\n"
            "p.connect('parsing-error', lambda _p, _s, e: errs.append(e.message))\n"
            "p.load_from_data(sys.stdin.read(), -1)\n"
            "if errs: sys.exit('\\n'.join(errs))\n"
        )
        proc = subprocess.run([sys.executable, "-c", script], input=css, capture_output=True, text=True, timeout=10)
        self.assertEqual(proc.returncode, 0, proc.stderr)


if __name__ == "__main__":
    unittest.main()
