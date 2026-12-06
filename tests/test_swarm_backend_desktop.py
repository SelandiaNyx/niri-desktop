"""Regression tests for backend-desktop audit, hardening, concurrency, and optimizations."""
from __future__ import annotations

from collections import Counter
import colorsys
import importlib.util
import io
import json
import logging
import math
import os
from pathlib import Path
import queue
import random
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest.mock import MagicMock, patch
from urllib import error as url_error

ROOT = Path(__file__).resolve().parent.parent
SHELL_DIR = ROOT / "niri/shell"
TOOLS_DIR = ROOT / "tools"
for _p in (str(SHELL_DIR), str(TOOLS_DIR)):
    if _p not in sys.path:
        sys.path.insert(0, _p)

import _desktop_event_loop as event_loop
import _desktop_kdl_edit as kdl_edit
import _desktop_wallpaper_props as wp_props
import ai_backend
import ai_store
import appearance
import audio_backend
import audio_events
import config_files_backend as cfg_be
import config_structured as cfg_st
import deploy
import display_backend
import engine_compatibility
import factory_defaults
import kdl_resolver
import live_update
import media_events
import night_light
import niri_events
import notification_events
import notification_history
import steam_workshop
import terminal_theme
import theme_palettes
import theme_renderers
import wallpaper
import wallpaper_audio
import wallpaper_fade
import wallpaper_options
import wallpaper_playlist


def _load_render_guard():
    spec = importlib.util.spec_from_file_location("niri_render_guard", TOOLS_DIR / "niri-render-guard.py")
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


class TestDesktopEventLoop(unittest.TestCase):
    def test_backoff_delay_caps_and_jitters_within_bounds(self):
        self.assertEqual(event_loop.backoff_delay(0.5, minimum=0.5, maximum=4.0, jitter=0.0), 1.0)
        self.assertEqual(event_loop.backoff_delay(3.0, minimum=0.5, maximum=4.0, jitter=0.0), 4.0)
        self.assertEqual(event_loop.backoff_delay(0.0, minimum=0.25, maximum=2.0, jitter=0.0), 0.25)
        for _ in range(30):
            val = event_loop.backoff_delay(1.0, minimum=0.5, maximum=4.0, jitter=0.2)
            self.assertGreaterEqual(val, 1.6)
            self.assertLessEqual(val, 2.4)

    def test_sleep_backoff_wakes_immediately_on_event(self):
        wake = threading.Event()
        stopped = [False]

        def trigger():
            time.sleep(0.03)
            stopped[0] = True
            wake.set()

        t0 = time.monotonic()
        threading.Thread(target=trigger, daemon=True).start()
        exited = event_loop.sleep_backoff(2.0, lambda: stopped[0], wake, poll=0.5, jitter=0.0)
        self.assertTrue(exited)
        self.assertLess(time.monotonic() - t0, 0.5)

    def test_sleep_backoff_returns_false_after_deadline(self):
        exited = event_loop.sleep_backoff(0.02, lambda: False, poll=0.01, jitter=0.0)
        self.assertFalse(exited)

    def test_reap_process_kills_sigterm_ignoring_child(self):
        event_loop.reap_process(None)
        proc = subprocess.Popen(
            [sys.executable, "-c", "import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); print('r', flush=True); time.sleep(30)"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        try:
            self.assertEqual(proc.stdout.read(1), b"r")
            event_loop.reap_process(proc, terminate_timeout=0.08, kill_timeout=2.0)
            self.assertIsNotNone(proc.poll())
            self.assertTrue(proc.stdout.closed)
            self.assertTrue(proc.stdin.closed)
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=2)

    def test_safe_callback_logs_and_swallows(self):
        called = []
        logger = logging.getLogger("test.desktop.event_loop")
        event_loop.safe_callback(lambda: called.append(1), logger, "ok")
        self.assertEqual(called, [1])
        with self.assertLogs(logger, level="DEBUG") as logs:
            event_loop.safe_callback(lambda: (_ for _ in ()).throw(RuntimeError("boom")), logger, "bad")
        self.assertTrue(any("boom" in line for line in logs.output))

    def test_copy_kdl_tree_filters_non_kdl_and_escaping_symlinks(self):
        with tempfile.TemporaryDirectory(prefix="selandia-kdl-tree-") as tmp:
            root = Path(tmp)
            src = root / "src"
            dst = root / "dst"
            outside = root / "secret.kdl"
            outside.write_text("secret 1\n", encoding="utf-8")
            (src / "conf").mkdir(parents=True)
            (src / "config.kdl").write_text("ok 1\n", encoding="utf-8")
            (src / "conf/sub.kdl").write_text("sub 1\n", encoding="utf-8")
            (src / "conf/ignore.png").write_bytes(b"PNG")
            (src / "conf/escape.kdl").symlink_to(outside)
            (src / "conf/dangling.kdl").symlink_to(root / "missing.kdl")
            (src / "conf/internal.kdl").symlink_to(src / "conf/sub.kdl")

            event_loop.copy_kdl_tree(src, dst)
            self.assertTrue((dst / "config.kdl").is_file())
            self.assertTrue((dst / "conf/sub.kdl").is_file())
            self.assertTrue((dst / "conf/internal.kdl").is_file())
            self.assertFalse((dst / "conf/ignore.png").exists())
            self.assertFalse((dst / "conf/escape.kdl").exists())
            self.assertFalse((dst / "conf/dangling.kdl").exists())


class TestAiSecurityAndStore(unittest.TestCase):
    def test_dangling_symlink_workspace_does_not_recurse(self):
        with tempfile.TemporaryDirectory(prefix="selandia-ai-store-") as tmp:
            state = Path(tmp) / "state"
            target_dir = state / "selandia-niri"
            target_dir.mkdir(parents=True)
            (target_dir / "ai-workspace.json").symlink_to(target_dir / "does-not-exist.json")
            with patch.dict(os.environ, {"XDG_STATE_HOME": str(state)}, clear=False):
                with self.assertRaises(ValueError):
                    ai_store.load()
                with self.assertRaises(ValueError):
                    ai_backend.load_settings()

    def test_validate_settings_loopback_and_ssrf_guards(self):
        for ok_url in (
            "http://localhost:11434",
            "http://127.0.0.1:11434",
            "http://[::1]:11434",
            "http://[::ffff:127.0.0.1]:11434",
            "https://api.example.com/v1",
        ):
            res = ai_backend.validate_settings({"provider": "ollama", "endpoint": ok_url})
            self.assertEqual(res["endpoint"], ok_url.rstrip("/"))

        for bad_url in (
            "https://169.254.169.254/latest/meta-data",
            "https://0.0.0.0:8443",
            "https://[::]:8443",
            "https://metadata.google.internal/computeMetadata/v1",
            "https://[fe80::1]:8443",
            "https://224.0.0.1:8443",
            "http://example.com:11434",
        ):
            with self.subTest(url=bad_url):
                with self.assertRaises(ValueError):
                    ai_backend.validate_settings({"provider": "ollama", "endpoint": bad_url})

    def test_redact_secrets_and_no_cause_leak_on_url_error(self):
        raw = "Bearer sk-secret-123 api_key=topsecret token:xyz999 customVal"
        redacted = ai_backend.redact_secrets(raw, extra_secrets=("customVal",))
        for secret in ("sk-secret-123", "topsecret", "xyz999", "customVal"):
            self.assertNotIn(secret, redacted)

        opener = MagicMock()
        opener.open.side_effect = url_error.URLError("failed Bearer sk-leak-999")
        settings = ai_backend.validate_settings({"provider": "ollama", "endpoint": "http://localhost:11434", "model": "qwen"})
        with patch.object(ai_backend.request, "build_opener", return_value=opener):
            with self.assertRaises(ValueError) as ctx:
                ai_backend._request(settings, "/api/chat", {"model": "qwen"})
        self.assertIsNone(ctx.exception.__cause__)
        self.assertNotIn("sk-leak-999", str(ctx.exception))

    def test_chat_stream_enforces_wall_clock_deadline(self):
        class _FakeResp:
            def __enter__(self):
                return self

            def __exit__(self, *args):
                return False

            def readline(self, _limit=-1):
                return b'{"message":{"content":"hi"},"done":false}\n'

        opener = MagicMock()
        opener.open.return_value = _FakeResp()
        settings = {"provider": "ollama", "endpoint": "http://localhost:11434", "model": "m"}
        ticks = iter([0.0, 1.0, 200.0])
        chunks = []
        with patch.object(ai_backend.request, "build_opener", return_value=opener), \
             patch.object(ai_backend.time, "monotonic", side_effect=lambda: next(ticks)):
            with self.assertRaises(ValueError) as ctx:
                ai_backend.chat_stream([{"role": "user", "content": "hi"}], settings, chunks.append)
        self.assertEqual(str(ctx.exception), ai_backend.TIMEOUT_ERROR)
        self.assertEqual(chunks, ["hi"])


class TestEventStreamsAndHistory(unittest.TestCase):
    def test_media_clock_initializes_at_and_guards_bad_dbus_params(self):
        clock = media_events.PlaybackClock()
        self.assertEqual(clock.at, 0.0)
        stop = threading.Event()
        watcher = media_events.MediaChanges(stop)
        bad_param = MagicMock()
        bad_param.unpack.side_effect = TypeError("malformed")
        # Must not raise on malformed D-Bus signal payloads.
        watcher._on_name_owner(None, None, None, None, None, bad_param) if hasattr(watcher, "_on_name_owner") else None
        watcher.close()
        self.assertTrue(watcher.done())

    def test_niri_events_skips_blank_lines_and_survives_callback_error(self):
        received = []
        stop = threading.Event()
        got_event = threading.Event()

        def bad_cb():
            received.append("hit")
            got_event.set()
            stop.set()
            raise RuntimeError("subscriber error")

        with tempfile.TemporaryDirectory(prefix="selandia-niri-sock-") as tmp:
            sock_path = Path(tmp) / "niri.sock"
            srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            srv.bind(str(sock_path))
            srv.listen(1)

            def serve():
                conn, _ = srv.accept()
                with conn:
                    conn.recv(64)
                    conn.sendall(
                        b'{"Ok":"Handled"}\n'
                        b'\n'
                        b'{"WorkspacesChanged":{"workspaces":[]}}\n'
                        b'{"WindowsChanged":{"windows":[]}}\n'
                    )
                    got_event.wait(timeout=2.0)

            st = threading.Thread(target=serve, daemon=True)
            st.start()
            try:
                feed = niri_events.DesktopFeed(stop, path=str(sock_path), on_change=bad_cb)
                feed.thread.start()
                self.assertTrue(got_event.wait(timeout=2.0))
                stop.set()
                feed.thread.join(timeout=2.0)
            finally:
                srv.close()
                st.join(timeout=1.0)
        self.assertGreaterEqual(len(received), 1)

    def test_audio_events_drains_buffered_line_on_fast_exit(self):
        stop = threading.Event()
        seen = threading.Event()

        def on_change():
            seen.set()
            stop.set()
            raise RuntimeError("cb fail")

        script = "print(\"Event 'change' on sink #1\", flush=True)"
        real_popen = subprocess.Popen

        def fake_popen(_argv, **kwargs):
            return real_popen([sys.executable, "-c", script], **kwargs)

        watcher = audio_events.AudioChanges(stop, facilities=("sink",), on_change=on_change)
        with patch.object(audio_events.subprocess, "Popen", side_effect=fake_popen):
            watcher.thread.start()
            self.assertTrue(seen.wait(timeout=3.0))
            watcher.close()
            watcher.thread.join(timeout=2.0)
        self.assertTrue(seen.is_set())

    def test_notification_history_batch_dedup_symlink_and_unique_quarantine(self):
        with tempfile.TemporaryDirectory(prefix="selandia-nhist-") as tmp:
            state = Path(tmp) / "state"
            target_dir = state / "selandia-niri"
            target_dir.mkdir(parents=True)
            secret = Path(tmp) / "outside.json"
            secret.write_text('{"limit": 20}\n', encoding="utf-8")
            (target_dir / "notification_settings.json").symlink_to(secret)
            with patch.dict(os.environ, {"XDG_STATE_HOME": str(state)}, clear=False):
                loaded = notification_history.load_settings()
                self.assertEqual(loaded["limit"], notification_history.DEFAULT_SETTINGS["limit"])

                # Batch record with duplicate in same batch
                added = notification_history.record_notifications([
                    {"app_name": "App", "summary": "Hello", "body": "World", "urgency": 1},
                    {"app_name": "App", "summary": "Hello", "body": "World", "urgency": 1},
                    {"app_name": "App2", "summary": "Second", "body": "Body", "urgency": 1},
                ])
                self.assertEqual(added, 2)
                entries = notification_history.load_history()
                self.assertEqual(len(entries), 2)

                # Same-second corrupt quarantine produces distinct backup paths
                hpath = notification_history.history_path()
                with patch.object(notification_history.time, "time", return_value=1700000000):
                    hpath.write_text("{broken1", encoding="utf-8")
                    notification_history._quarantine_corrupt_history(hpath)
                    hpath.write_text("{broken2", encoding="utf-8")
                    notification_history._quarantine_corrupt_history(hpath)
                baks = list(hpath.parent.glob(f"{hpath.name}.corrupt-*"))
                self.assertEqual(len(baks), 2)

    def test_notification_events_batches_history_writes(self):
        hq: queue.Queue = queue.Queue()
        hstop = threading.Event()
        batches = []

        def fake_batch(items):
            batches.append(list(items))
            return len(items)

        hq.put({"app_name": "A", "summary": "1", "body": ""})
        hq.put({"app_name": "A", "summary": "2", "body": ""})
        hq.put({"app_name": "A", "summary": "3", "body": ""})
        hstop.set()
        with patch.object(notification_history, "record_notifications", side_effect=fake_batch):
            notification_events.NotificationFeed._history_writer_loop(hq, hstop)
        self.assertEqual(len(batches), 1)
        self.assertEqual(len(batches[0]), 3)


class TestConfigSecurityAndKdl(unittest.TestCase):
    def test_sysctl_blocks_slash_bypass_and_usermodehelper(self):
        ok1, _ = cfg_be._validate_sysctl("kernel/core_pattern = |/bin/sh\n")
        self.assertFalse(ok1)
        ok2, _ = cfg_be._validate_sysctl("kernel.usermodehelper.bset = 0\n")
        self.assertFalse(ok2)
        ok3, _ = cfg_be._validate_sysctl("vm.swappiness = 10\n")
        self.assertTrue(ok3)

    def test_udev_blocks_run_and_import_variants(self):
        for bad in (
            'ACTION=="add", RUN{program}+="/bin/sh -c id"\n',
            'ACTION=="add", RUN{builtin}+="kmod load evil"\n',
            'ACTION=="add", IMPORT{ program }="/bin/sh"\n',
        ):
            with self.subTest(line=bad):
                ok, _ = cfg_be._validate_udev(bad)
                self.assertFalse(ok)

    def test_config_backups_ignore_and_refuse_symlinks(self):
        with tempfile.TemporaryDirectory(prefix="selandia-cfg-bak-") as tmp:
            root = Path(tmp)
            state = root / "state"
            cfg_home = root / "config"
            secret = root / "secret.txt"
            secret.write_text("SECRET", encoding="utf-8")
            bdir = state / "selandia-niri/config-backups/niri.local"
            bdir.mkdir(parents=True)
            (bdir / "20260101-000000.bak").symlink_to(secret)
            with patch.dict(os.environ, {"XDG_STATE_HOME": str(state), "XDG_CONFIG_HOME": str(cfg_home)}, clear=False):
                self.assertEqual(cfg_be.list_backups("niri.local"), [])
                # Symlinked folder itself must also be excluded.
                shutil.rmtree(bdir)
                real_dir = root / "real_bak"
                real_dir.mkdir()
                (real_dir / "20260101-000000.bak").write_text("ok", encoding="utf-8")
                bdir.symlink_to(real_dir)
                self.assertEqual(cfg_be.list_backups("niri.local"), [])

    def test_zram_and_gamemode_block_ini_injection(self):
        with self.assertRaises(ValueError):
            cfg_st.zram_render({"zram_size": "1024\n[evil]\nfoo = bar"})
        with self.assertRaises(ValueError):
            cfg_st.zram_render({"extra": {"bad=key": "1"}})
        with self.assertRaises(ValueError):
            cfg_st.zram_render({"swap_priority": True})
        with self.assertRaises(ValueError):
            cfg_st.gamemode_render({"desiredgov": "performance\n[custom]\nstart=/tmp/pwn"})
        with self.assertRaises(ValueError):
            cfg_st.gamemode_render({"renice": False})

    def test_earlyoom_and_layout_reject_injection_and_non_finite(self):
        with self.assertRaises(ValueError):
            cfg_st.earlyoom_build_args_str({"mem_warn": '10" $(id) "'})
        with self.assertRaises(ValueError):
            cfg_st.earlyoom_build_args_str({"mem_warn": "10", "mem_kill": "5;sh"})
        with self.assertRaises(ValueError):
            cfg_st.earlyoom_build_args_str({"report_interval": True})
        with self.assertRaises(ValueError):
            cfg_st.earlyoom_build_args_str({"report_interval": -5})
        self.assertIn("-m 10,5.5", cfg_st.earlyoom_build_args_str({"mem_warn": "10", "mem_kill": "5.5", "report_interval": 0}))

        for bad in ([float("nan")], [float("inf")], [True]):
            with self.assertRaises(ValueError):
                cfg_st.layout_render({"preset_column_widths": bad})
        with self.assertRaises(ValueError):
            cfg_st.layout_render({"shadow": {"color": "#000000\x7f"}})
        with self.assertRaises(ValueError):
            cfg_st.games_rules_add_rule("", app_id=123)  # type: ignore[arg-type]

    def test_kdl_window_rule_spans_handles_comments_raw_strings_and_slashdash(self):
        sample = (
            '// window-rule { fake }\n'
            '/* outer /* nested */ window-rule { fake } */\n'
            '/- window-rule {\n    match app-id="disabled"\n}\n'
            'window-rule {\n    match title=r#"a } b"#\n    open-fullscreen true\n}\n'
        )
        spans = kdl_edit.find_window_rule_spans(sample)
        self.assertEqual(len(spans), 1)
        block = sample[spans[0][0]:spans[0][1]]
        self.assertIn('title=r#"a } b"#', block)
        self.assertTrue(block.endswith("}"))


class TestWallpaperAndSatellites(unittest.TestCase):
    def test_crash_recovery_uses_preview_mode_not_static(self):
        fake_sup = MagicMock()
        fake_proc = MagicMock()
        fake_proc.poll.return_value = 1
        fake_proc.returncode = 1
        fake_sup.renderer = fake_proc
        settings = {"selection": {"path": "/tmp/demo.mp4", "mode": "live", "fallback": ""}}
        playlist = {"enabled": False, "trigger": "timer"}
        cc, backoff, _retry = wallpaper._recover_dead_renderer(fake_sup, settings, playlist, 10.0, 3, 4.0, 0.0)
        self.assertEqual(cc, 0)
        self.assertEqual(backoff, 1.0)
        called_settings = fake_sup.replace.call_args[0][0]
        self.assertEqual(called_settings["selection"]["mode"], "preview")

    def test_extract_seed_matches_colorsys_reference_and_fallback(self):
        def ref_seed(pixels: bytes, width: int, height: int, stride: int, channels: int) -> str:
            buckets = Counter()
            for y in range(height):
                for x in range(width):
                    offset = y * stride + x * channels
                    if channels == 4 and pixels[offset + 3] < 128:
                        continue
                    rgb = tuple(pixels[offset + c] for c in range(3))
                    _, light, saturation = colorsys.rgb_to_hls(*(c / 255 for c in rgb))
                    if .08 < light < .94:
                        buckets[tuple(c // 24 for c in rgb)] += .15 + saturation
            if not buckets:
                return "#808080"
            return "#" + "".join(f"{min(255, c * 24 + 12):02x}" for c in buckets.most_common(1)[0][0])

        svg = ROOT / "niri/assets/selandia-glass.svg"
        img = wallpaper.pixbuf(svg, 64, 64)
        expected = ref_seed(img.get_pixels(), img.get_width(), img.get_height(), img.get_rowstride(), img.get_n_channels())
        self.assertEqual(wallpaper.extract_seed(svg), expected)

        # Transparent / black image falls back to #808080
        fake_img = MagicMock()
        fake_img.get_pixels.return_value = bytes([0, 0, 0, 0] * 16)
        fake_img.get_width.return_value = 4
        fake_img.get_height.return_value = 4
        fake_img.get_rowstride.return_value = 16
        fake_img.get_n_channels.return_value = 4
        with patch.object(wallpaper, "pixbuf", return_value=fake_img):
            self.assertEqual(wallpaper.extract_seed(svg), "#808080")

    def test_wallpaper_symlink_guards_and_unique_quarantine(self):
        with tempfile.TemporaryDirectory(prefix="selandia-wp-sec-") as tmp:
            root = Path(tmp)
            state = root / "state"
            sdir = state / "selandia-niri"
            sdir.mkdir(parents=True)
            outside = root / "outside.json"
            outside.write_text('{"paused": true}\n', encoding="utf-8")
            (sdir / "wallpaper.json").symlink_to(outside)
            with patch.dict(os.environ, {"XDG_STATE_HOME": str(state)}, clear=False):
                self.assertFalse(wallpaper.load_settings()["paused"])
                with self.assertRaises(OSError):
                    wallpaper.atomic_write(sdir / "wallpaper.json", b"{}")
                tx = sdir / "wallpaper-transition.json"
                tx.symlink_to(outside)
                with self.assertRaises(OSError):
                    wallpaper.recover_transition(quarantine=False)
                wallpaper.recover_transition(quarantine=True)
                self.assertFalse(tx.is_symlink())
                self.assertTrue(outside.exists())

                with patch.object(wallpaper.time, "time", return_value=1700000001):
                    tx.write_text("bad1", encoding="utf-8")
                    wallpaper._quarantine_transition(tx, "test1")
                    tx.write_text("bad2", encoding="utf-8")
                    wallpaper._quarantine_transition(tx, "test2")
                self.assertEqual(len(list(sdir.glob("wallpaper-transition.json.bak-*"))), 2)

    def test_wallpaper_props_ignore_bool_nan_inf(self):
        with tempfile.TemporaryDirectory(prefix="selandia-wp-props-") as tmp:
            pdir = Path(tmp)
            (pdir / "project.json").write_text("{}", encoding="utf-8")
            fake_meta = {
                "general": {
                    "properties": {
                        "speed": {
                            "type": "slider",
                            "text": "<b>Speed</b>",
                            "value": 1,
                            "min": True,
                            "max": float("inf"),
                            "step": float("nan"),
                            "order": False,
                            "precision": True,
                            "fraction": True,
                        }
                    }
                }
            }
            props = wp_props.read_project_properties(pdir, lambda _p: fake_meta)
            self.assertEqual(len(props), 1)
            self.assertIsNone(props[0]["min"])
            self.assertIsNone(props[0]["max"])
            self.assertEqual(props[0]["order"], 9999)
            self.assertEqual(props[0]["label"], "Speed")

        win_cfg = {
            "user1": {
                "wproperties": {
                    r"C:\Steam\steamapps\workshop\content\431960\12345\project.json": {
                        "Monitor0": {
                            "alignment": True,  # bool must not map to alignment 1
                            "rate": float("nan"),
                            "brightness": float("inf"),
                            "custom_nan": float("nan"),
                            "ok_flag": True,
                        }
                    }
                }
            }
        }
        entries = wp_props.extract_windows_preset_entries(
            win_cfg, {"12345": "/ws/12345"}, wallpaper_options.WALLPAPER_PROPS_DEFAULT
        )
        self.assertEqual(len(entries), 1)
        self.assertEqual(entries[0][1]["wallpaper_properties"]["alignment"], "")
        self.assertEqual(entries[0][1]["scene_properties"], {"ok_flag": "1"})

    def test_wallpaper_fade_guards_zero_size_and_unsupported_layer_shell(self):
        self.assertEqual(wallpaper_fade.geometry(0, 100, 1920, 1080, "fill"), (0.0, 0.0, 1.0, 1.0))
        self.assertEqual(wallpaper_fade.geometry(100, -1, 1920, 1080, "stretch"), (0.0, 0.0, 1.0, 1.0))
        args = MagicMock(image="unused.png", mode="fill", duration=0.5, ready="/tmp/r", begin="/tmp/b")
        with patch.object(wallpaper_fade.GdkPixbuf.Pixbuf, "new_from_file", return_value=MagicMock()), \
             patch.object(wallpaper_fade.Gdk.Display, "get_default", return_value=MagicMock()), \
             patch.object(wallpaper_fade.GtkLayerShell, "is_supported", return_value=False):
            with self.assertRaises(RuntimeError):
                wallpaper_fade.main(args)

    def test_wallpaper_options_del_char_and_weighted_playlist_and_compat(self):
        clean = lambda p: Path(str(p))
        entry = wallpaper_options.normalize_wallpaper_prop_entry({"schemecolor": "1 0 0\x7f"})
        self.assertEqual(entry["schemecolor"], "")
        sp = wallpaper_options.scene_properties({"/a": {"k" * 81: "1", "ok": "val\x7f", "good": "ok"}}, clean)
        self.assertEqual(sp, {"/a": {"good": "ok"}})

        pl = {
            "order": "random",
            "items": [
                {"path": "/cur", "mode": "live", "enabled": True, "weight": 1},
                {"path": "/heavy", "mode": "live", "enabled": True, "weight": 100},
                {"path": "/light", "mode": "live", "enabled": True, "weight": 1},
            ],
        }
        state = random.getstate()
        try:
            random.seed(42)
            heavy_first = 0
            for _ in range(100):
                order = wallpaper_playlist.candidates(pl, {"path": "/cur", "mode": "live"})
                self.assertEqual({i["path"] for i in order}, {"/heavy", "/light"})
                if order[0]["path"] == "/heavy":
                    heavy_first += 1
            self.assertGreater(heavy_first, 85)
        finally:
            random.setstate(state)

        with tempfile.TemporaryDirectory(prefix="selandia-compat-") as tmp:
            root = Path(tmp)
            real = root / "lib.so"
            real.write_bytes(b"ELF")
            link = root / "link.so"
            link.symlink_to(real)
            with self.assertRaises(ValueError):
                engine_compatibility.fingerprint(link)
            with self.assertRaises(ValueError):
                engine_compatibility.fingerprint(root)
            self.assertEqual(len(engine_compatibility.fingerprint(real)), 64)

    def test_wallpaper_audio_rejects_dead_states_and_symlink_state(self):
        for dead in ("Z", "X", "x"):
            fake_stat = f"123 (mpv) {dead} 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 0 1 0 9999 0 0"
            st_obj = MagicMock(st_uid=os.getuid())
            with patch.object(Path, "stat", return_value=st_obj), \
                 patch.object(Path, "read_text", return_value=fake_stat):
                with self.assertRaises(ValueError):
                    wallpaper_audio.process_identity(123)

        with tempfile.TemporaryDirectory(prefix="selandia-wpaudio-") as tmp:
            root = Path(tmp)
            wp_dir = root / "wireplumber"
            wp_dir.mkdir()
            outside = root / "outside"
            outside.write_text('Output/Audio:application.id:mpv={"target":"sink1"}\n', encoding="utf-8")
            (wp_dir / "stream-properties").symlink_to(outside)
            with patch.dict(os.environ, {"XDG_STATE_HOME": str(root)}, clear=False):
                self.assertIsNone(wallpaper_audio.saved_stream_target("video"))


class TestSteamWorkshopAndNightLight(unittest.TestCase):
    def test_steam_session_guards_and_redaction_and_acf(self):
        with tempfile.TemporaryDirectory(prefix="selandia-steam-") as tmp:
            root = Path(tmp)
            state = root / "state"
            sdir = state / "selandia-niri"
            sdir.mkdir(parents=True)
            outside = root / "outside.json"
            outside.write_text('{"steamLoginSecure":"secret","sessionid":"sid"}\n', encoding="utf-8")
            sp = sdir / "steam-workshop-session.json"
            sp.symlink_to(outside)
            with patch.dict(os.environ, {"XDG_STATE_HOME": str(state)}, clear=False):
                empty_sess = steam_workshop.load_session()
                self.assertFalse(empty_sess["authenticated"])
                self.assertEqual(empty_sess["cookies"], {})
                sp.unlink()
                sp.write_bytes(b" " * (300 * 1024))
                self.assertFalse(steam_workshop.load_session()["authenticated"])
                with self.assertRaises(ValueError):
                    steam_workshop.save_session({"steamLoginSecure": "tok\r\nX-Injected: 1", "sessionid": "sid123"})

        self.assertEqual(steam_workshop._safe_author_url("javascript:alert(1)"), "")
        self.assertEqual(steam_workshop._safe_author_url("https://steamcommunity.com/id/test"), "https://steamcommunity.com/id/test")
        red = steam_workshop._redact_session_text(
            "Cookie: steamLoginSecure=abc123456; sessionid=xyz789012",
            {"cookies": {"steamLoginSecure": "abc123456", "sessionid": "xyz789012"}},
        )
        self.assertNotIn("abc123456", red)
        self.assertNotIn("xyz789012", red)

        acf_text = (
            '"AppWorkshop"\n{\n'
            '  "WorkshopItemsInstalled"\n  {\n    "111"\n    {\n      "size" "100"\n    }\n  }\n'
            '  "WorkshopItemDetails"\n  {\n    "222"\n    {\n      "manifest" "999"\n    }\n  }\n'
            '}\n'
        )
        sections = steam_workshop._parse_acf_sections(acf_text, ("WorkshopItemsInstalled", "WorkshopItemDetails"))
        self.assertEqual(sections["WorkshopItemsInstalled"], {"111": {"size": "100"}})
        self.assertEqual(sections["WorkshopItemDetails"], {"222": {"manifest": "999"}})

    def test_night_light_rejects_non_finite_bool_and_symlink(self):
        for bad in (float("inf"), float("-inf"), float("nan"), True, False):
            with self.subTest(kelvin=bad):
                validated = night_light.validate({"enabled": True, "kelvin": bad, "start_hour": bad, "end_hour": bad})
                self.assertEqual(validated["kelvin"], night_light.DEFAULTS["kelvin"])
                self.assertEqual(validated["start_hour"], night_light.DEFAULTS["start_hour"])
                self.assertEqual(validated["end_hour"], night_light.DEFAULTS["end_hour"])
        with tempfile.TemporaryDirectory(prefix="selandia-nl-") as tmp:
            root = Path(tmp)
            state = root / "state"
            sdir = state / "selandia-niri"
            sdir.mkdir(parents=True)
            outside = root / "outside.json"
            outside.write_text('{"enabled": true, "kelvin": 3500}\n', encoding="utf-8")
            (sdir / "night-light.json").symlink_to(outside)
            with patch.dict(os.environ, {"XDG_STATE_HOME": str(state)}, clear=False):
                self.assertEqual(night_light.load_settings(), night_light.DEFAULTS)


class TestThemeAppearanceAndKdlResolver(unittest.TestCase):
    def test_mascot_asset_blocks_path_traversal(self):
        with tempfile.TemporaryDirectory(prefix="selandia-mascot-") as tmp:
            base = Path(tmp)
            miku = base / "assets/miku"
            miku.mkdir(parents=True)
            (base / "assets/miku-blueprint-secret.png").write_bytes(b"PNG")
            res = appearance.mascot_asset("miku_blueprint", "../miku-blueprint-secret", base=base)
            self.assertEqual(res, miku / "miku-blueprint-avatar.png")

    def test_theme_renderers_tnum_parses_in_gtk3(self):
        files = appearance.render_files(appearance.DEFAULTS)
        self.assertNotIn('"tnum 1"', files["panel.css"])
        self.assertNotIn('"tnum 1"', files["eww.css"])
        self.assertIn('font-feature-settings: "tnum";', files["panel.css"])
        self.assertIn('font-feature-settings: "tnum";', files["eww.css"])

        import gi
        gi.require_version("Gtk", "3.0")
        from gi.repository import Gtk
        for name in ("panel.css", "eww.css"):
            provider = Gtk.CssProvider()
            errors = []
            provider.connect("parsing-error", lambda _p, _s, err: errors.append(str(err)))
            provider.load_from_data(files[name].encode("utf-8"))
            self.assertEqual(errors, [], f"GTK3 CSS errors in {name}: {errors}")

    def test_terminal_theme_apply_computes_palette_tokens_once(self):
        with tempfile.TemporaryDirectory(prefix="selandia-term-") as tmp:
            root = Path(tmp)
            cfg = root / "config"
            home = root / "home"
            state = root / "state/terminal-theme.json"
            cfg.mkdir()
            home.mkdir()
            orig = terminal_theme.palette_tokens
            calls = []

            def counted(settings=None):
                calls.append(1)
                return orig(settings)

            with patch.object(terminal_theme, "palette_tokens", side_effect=counted):
                terminal_theme.apply(appearance.DEFAULTS, config_home=cfg, home_dir=home, state_path=state, reload=False)
            self.assertEqual(len(calls), 1)

    def test_kdl_resolver_cache_hit_and_invalidation(self):
        kdl_resolver.clear_cache()
        with tempfile.TemporaryDirectory(prefix="selandia-kdl-cache-") as tmp:
            base = Path(tmp)
            (base / "config.kdl").write_text('include "a.kdl"\ninclude optional=true "opt.kdl"\n', encoding="utf-8")
            (base / "a.kdl").write_text("layout {\n    gaps 8\n}\n", encoding="utf-8")
            self.assertEqual(kdl_resolver.effective("layout/gaps", base=base).value, 8)
            idx1 = kdl_resolver._cached_index(base)
            idx2 = kdl_resolver._cached_index(base)
            self.assertIs(idx1, idx2)

            # Mutating included file invalidates cache
            (base / "a.kdl").write_text("layout {\n    gaps 24\n}\n", encoding="utf-8")
            self.assertEqual(kdl_resolver.effective("layout/gaps", base=base).value, 24)
            self.assertIsNot(idx1, kdl_resolver._cached_index(base))

            # Creating previously absent optional include invalidates cache
            (base / "opt.kdl").write_text("layout {\n    gaps 32\n}\n", encoding="utf-8")
            self.assertEqual(kdl_resolver.effective("layout/gaps", base=base).value, 32)
            kdl_resolver.clear_cache()


class TestFactoryDefaultsAudioAndTools(unittest.TestCase):
    def test_factory_defaults_backs_up_resets_and_restores_display_settings_json(self):
        with tempfile.TemporaryDirectory(prefix="selandia-fdef-disp-") as tmp:
            root = Path(tmp)
            niri_dir = root / "niri"
            cfg_dir = root / "config"
            state_dir = root / "state"
            shutil.copytree(ROOT / "niri", niri_dir, ignore=shutil.ignore_patterns("__pycache__", "*.pyc", "assets"))
            (niri_dir / "assets/icons").mkdir(parents=True, exist_ok=True)
            (niri_dir / "assets/miku").mkdir(parents=True, exist_ok=True)
            cfg_dir.mkdir()
            disp_state = state_dir / "selandia-niri/display"
            disp_state.mkdir(parents=True)
            sample_out = {
                "DP-1": {
                    "mode": "1920x1080@60",
                    "scale": 1.0,
                    "max_bpc": None,
                    "transform": "normal",
                    "x": 0,
                    "y": 0,
                    "vrr": False,
                }
            }
            orig_json = json.dumps({"version": 1, "outputs": sample_out}, indent=2) + "\n"
            orig_kdl = display_backend.render_settings(sample_out)
            (disp_state / "settings.json").write_text(orig_json, encoding="utf-8")
            (disp_state / "pending.json").write_text('{"token":"stale"}\n', encoding="utf-8")
            (niri_dir / "conf/display-settings.kdl").write_text(orig_kdl, encoding="utf-8")

            env = {
                **os.environ,
                "XDG_CONFIG_HOME": str(cfg_dir),
                "XDG_STATE_HOME": str(state_dir),
                "SELANDIA_SKIP_LIVE_RELOAD": "1",
            }
            with patch.dict(os.environ, env, clear=False):
                res = factory_defaults.load_defaults(
                    modules=("desktop",), include_displays=True, base=niri_dir, reload_live=False
                )
                self.assertIn("displays", res["modules"])
                self.assertFalse((disp_state / "settings.json").exists())
                self.assertFalse((disp_state / "pending.json").exists())
                self.assertEqual(
                    (niri_dir / "conf/display-settings.kdl").read_text(encoding="utf-8"),
                    display_backend.render_settings({}),
                )
                factory_defaults.restore_snapshot(res["snapshot_id"], base=niri_dir, reload_live=False)
                self.assertEqual((disp_state / "settings.json").read_text(encoding="utf-8"), orig_json)
                self.assertEqual((niri_dir / "conf/display-settings.kdl").read_text(encoding="utf-8"), orig_kdl)

    def test_deploy_required_sources_and_symlink_manifest(self):
        for rel in (
            "niri/shell/_desktop_event_loop.py",
            "niri/shell/_desktop_kdl_edit.py",
            "niri/shell/_desktop_wallpaper_props.py",
        ):
            self.assertIn(rel, deploy.REQUIRED_SOURCES)
            self.assertTrue((ROOT / rel).is_file())
        with tempfile.TemporaryDirectory(prefix="selandia-deploy-") as tmp:
            root = Path(tmp)
            outside = root / "outside.json"
            outside.write_text('{"entries": {}}\n', encoding="utf-8")
            manifest = root / "install.json"
            manifest.symlink_to(outside)
            with patch.object(deploy, "MANIFEST", manifest):
                with self.assertRaises(RuntimeError):
                    deploy.read_manifest()

    def test_live_update_rejects_symlink_journal_and_bad_index(self):
        with tempfile.TemporaryDirectory(prefix="selandia-live-") as tmp:
            root = Path(tmp)
            target = root / "proj"
            jdir = root / "journal"
            target.mkdir()
            jdir.mkdir()
            outside = root / "out.json"
            outside.write_text("{}", encoding="utf-8")
            (jdir / "journal.json").symlink_to(outside)
            upd = live_update.Update(target, jdir)
            with self.assertRaises(ValueError):
                upd.read()
            (jdir / "journal.json").unlink()
            (jdir / "journal.json").write_text(
                json.dumps({"version": 1, "target": str(target.resolve()), "state_path": None,
                            "phase": "prepared", "files": [{"relative": "a.txt", "index": -1}]}),
                encoding="utf-8",
            )
            with self.assertRaises(ValueError):
                upd.read()

    def test_render_guard_build_block_rejects_kdl_injection(self):
        guard = _load_render_guard()
        for bad in ('/dev/dri/foo"\nexec', "/dev/dri/foo\\bar", "/dev/dri/foo\x00bar"):
            with self.assertRaises(ValueError):
                guard.build_block(bad)
        ok = guard.build_block("/dev/dri/by-path/pci-0000:03:00.0-render")
        self.assertIn('render-drm-device "/dev/dri/by-path/pci-0000:03:00.0-render"', ok)

    def test_audio_backend_del_char_and_invalid_stream_volume(self):
        with self.assertRaises(ValueError):
            audio_backend._name("sink\x7fname")
        with self.assertRaises(ValueError):
            audio_backend.set_stream_audio({"kind": "sink-input", "index": 1}, volume="not-a-number")


if __name__ == "__main__":
    unittest.main()
