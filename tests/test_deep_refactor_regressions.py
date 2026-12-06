"""End-to-end regression tests for deep refactoring across Waves 1-5."""
from __future__ import annotations

import json
import os
from pathlib import Path
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest.mock import MagicMock, patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "niri/shell"))

import ai_backend
import ai_store
import audio_backend
import brightness
import capability_registry
import clipboard_menu
import config_files_backend
import config_structured
import desktop_settings
import factory_defaults
import fcitx5_theme
import frontend_state
import gaming_backend
import gpu_metrics
import gpu_routing_backend
import io_utils
import island
import kdl_resolver
import live_probe
import metrics
import niri_events
import omni_ui
import performance_backend
import polkit_agent
import polkit_helper
import process_backend
import reload_components
import shortcuts
import steam_workshop
import system_tweaks_backend
import terminal_theme


class Wave1IoAndThemeTests(unittest.TestCase):
    def test_xdg_helpers_fallback_on_empty_string(self):
        with patch.dict(os.environ, {"XDG_CONFIG_HOME": "", "XDG_STATE_HOME": "   "}, clear=False):
            self.assertEqual(io_utils.xdg_config_home(), Path.home() / ".config")
            self.assertEqual(io_utils.xdg_state_home(), Path.home() / ".local/state")

    def test_file_lock_rejects_symlink_and_reentrant_lock_nests(self):
        with tempfile.TemporaryDirectory(prefix="selandia-io-") as tmp:
            root = Path(tmp)
            target = root / "real.lock"
            target.write_text("", encoding="utf-8")
            link = root / "evil.lock"
            link.symlink_to(target)
            with self.assertRaises(OSError):
                with io_utils.file_lock(link):
                    pass

            lock_path = root / "nested.lock"
            entered = []
            with io_utils.reentrant_file_lock(lock_path):
                entered.append(1)
                with io_utils.reentrant_file_lock(lock_path):
                    entered.append(2)
            self.assertEqual(entered, [1, 2])
            self.assertEqual(lock_path.stat().st_mode & 0o777, 0o600)

    def test_safe_parent_rejects_path_outside_root_without_looping(self):
        with tempfile.TemporaryDirectory(prefix="selandia-parent-") as tmp:
            root = Path(tmp) / "sandbox"
            root.mkdir()
            outside = Path(tmp) / "other" / "file.conf"
            with self.assertRaises(OSError):
                io_utils.safe_parent(outside, root)

    def test_verify_pid_cmdline_rejects_starttime_mismatch(self):
        pid = os.getpid()
        fields = io_utils.read_proc_stat_fields(pid)
        self.assertIsNotNone(fields)
        _state, start = fields
        self.assertTrue(io_utils.verify_pid_cmdline(pid, "python", starttime=start))
        self.assertFalse(io_utils.verify_pid_cmdline(pid, "python", starttime=start + 999999))

    def test_fcitx5_and_terminal_journal_reject_path_traversal(self):
        self.assertFalse(fcitx5_theme._valid_theme_filename("../escape.png"))
        self.assertFalse(fcitx5_theme._valid_theme_filename("/etc/passwd"))
        self.assertTrue(fcitx5_theme._valid_theme_filename("theme.conf"))

        with tempfile.TemporaryDirectory(prefix="selandia-term-j-") as tmp:
            jpath = Path(tmp) / "journal.json"
            jpath.write_text(json.dumps({
                "version": 1,
                "status": "committed",
                "files": {"../../evil": {"existed": False}},
            }), encoding="utf-8")
            with self.assertRaises((ValueError, RuntimeError)):
                terminal_theme._load_journal(jpath)

    def test_terminal_theme_reapply_preserves_intervening_user_edits(self):
        with tempfile.TemporaryDirectory(prefix="selandia-term-reapply-") as tmp:
            root = Path(tmp)
            cfg = root / "config"
            home = root / "home"
            state = root / "state/terminal-theme.json"
            btop_conf = cfg / "btop/btop.conf"
            btop_conf.parent.mkdir(parents=True)
            btop_conf.write_text('color_theme = "Default"\nupdate_ms = 1000\n', encoding="utf-8")
            home.mkdir()
            terminal_theme.apply(config_home=cfg, home_dir=home, state_path=state, reload=False)
            # User changes an unrelated key after first apply
            cur = btop_conf.read_text(encoding="utf-8")
            btop_conf.write_text(cur.replace("update_ms = 1000", "update_ms = 250"), encoding="utf-8")
            terminal_theme.apply(config_home=cfg, home_dir=home, state_path=state, reload=False)
            self.assertIn("update_ms = 250", btop_conf.read_text(encoding="utf-8"))


class Wave2DaemonHardeningTests(unittest.TestCase):
    def test_reload_components_validates_css_and_rejects_mismatched_pid(self):
        with tempfile.TemporaryDirectory(prefix="selandia-css-") as tmp:
            base = Path(tmp)
            (base / "theme").mkdir()
            (base / "swaync").mkdir()
            (base / "swaync/style.css").write_text("window { color: #ffffff; }\n", encoding="utf-8")
            (base / "theme/eww.css").write_text("window { color: #ffffff; }\n", encoding="utf-8")
            reload_components.validate_css(base)
            (base / "theme/eww.css").write_text("window { color: ;;; {{{ \n", encoding="utf-8")
            with self.assertRaises(RuntimeError):
                reload_components.validate_css(base)
        self.assertFalse(reload_components._is_bar_supervisor(os.getpid(), starttime=1))

    def test_niri_desktop_state_skips_window_layouts_changed(self):
        state = niri_events.DesktopState()
        self.assertFalse(state.apply({"WindowLayoutsChanged": {"changes": []}}))
        self.assertTrue(state.apply({"WorkspacesChanged": {"workspaces": [{"id": 1, "idx": 1, "is_focused": True}]}}))

    def test_island_coalesced_latest_worker_coalesces_burst(self):
        seen: list[int] = []
        started = threading.Event()
        release = threading.Event()
        done = threading.Event()

        def handler(val: int):
            seen.append(val)
            if val == 1:
                started.set()
                release.wait(timeout=2.0)
            if val == 5:
                done.set()

        worker = island._CoalescedLatestWorker(handler)
        worker.submit(1)
        self.assertTrue(started.wait(timeout=2.0))
        for n in (2, 3, 4, 5):
            worker.submit(n)
        release.set()
        self.assertTrue(done.wait(timeout=2.0))
        self.assertEqual(seen[0], 1)
        self.assertEqual(seen[-1], 5)
        self.assertLess(len(seen), 5)

    def test_bar_backend_slider_onchange_guards_state_kind(self):
        src = (ROOT / "niri/shell/bar_backend.py").read_text(encoding="utf-8")
        self.assertIn('case "${state.kind}" in volume|brightness)', src)
        self.assertIn("env -u LD_PRELOAD", src)


class Wave3SecurityAndPrivilegeTests(unittest.TestCase):
    def test_polkit_helper_rejects_unlisted_binary_and_symlink_target(self):
        self.assertNotIn("pacman", polkit_helper._ALLOWED_BINARIES)
        with self.assertRaises((ValueError, PermissionError, RuntimeError)):
            polkit_helper.run_privileged(["pacman", "-Q"])
        with tempfile.TemporaryDirectory(prefix="selandia-pk-") as tmp:
            real_f = Path(tmp) / "real.conf"
            real_f.write_text("x=1\n", encoding="utf-8")
            link_f = Path(tmp) / "link.conf"
            link_f.symlink_to(real_f)
            with patch.object(polkit_helper, "_ALLOWED_SYSTEM_CONFIGS", frozenset({str(link_f)})):
                with self.assertRaises((ValueError, RuntimeError, OSError)):
                    polkit_helper.write_system_config(str(link_f), "x=2\n")

    def test_factory_defaults_rejects_manifest_traversal(self):
        with tempfile.TemporaryDirectory(prefix="selandia-fd-") as tmp:
            state = Path(tmp) / "state"
            snap_dir = state / "selandia-niri/snapshots/20260101-120000-test"
            snap_dir.mkdir(parents=True)
            (snap_dir / "manifest.json").write_text(json.dumps({
                "id": "20260101-120000-test",
                "entries": [{"key": "niri.layout", "backup": "../evil.bak", "existed": True}],
            }), encoding="utf-8")
            with patch.dict(os.environ, {"XDG_STATE_HOME": str(state)}):
                with self.assertRaises((ValueError, RuntimeError)):
                    factory_defaults.restore_snapshot("20260101-120000-test", base=Path(tmp) / "niri", reload_live=False)

    def test_config_files_backend_rejects_dangerous_system_directives(self):
        ok_sys, _ = config_files_backend.validate_content("sys.sysctl", "kernel.core_pattern = |/tmp/pwn\n")
        self.assertFalse(ok_sys)
        ok_mod, _ = config_files_backend.validate_content("sys.xe", "install xe /bin/sh\n")
        self.assertFalse(ok_mod)
        ok_udev, _ = config_files_backend.validate_content("sys.udev_arc", 'ACTION=="add", RUN+="/tmp/pwn"\n')
        self.assertFalse(ok_udev)

    def test_system_tweaks_rejects_injection_and_bool_swappiness(self):
        ok_bs, _ = system_tweaks_backend.set_screenshot_dir("/tmp/shots\\042evil")
        self.assertFalse(ok_bs)
        ok_nl, _ = system_tweaks_backend.set_screenshot_dir("/tmp/shots\nspawn-at-startup \"sh\"")
        self.assertFalse(ok_nl)
        ok_bool, _ = system_tweaks_backend.set_swappiness(True)
        self.assertFalse(ok_bool)
        ok_oob, _ = system_tweaks_backend.set_swappiness(999)
        self.assertFalse(ok_oob)

    def test_gpu_routing_waydroid_rejects_symlink_and_rolls_back(self):
        with tempfile.TemporaryDirectory(prefix="selandia-wd-") as tmp:
            wd = Path(tmp) / "waydroid"
            wd.mkdir()
            outside = Path(tmp) / "outside.cfg"
            outside.write_text("secret=1\n", encoding="utf-8")
            (wd / "waydroid.cfg").symlink_to(outside)
            gpu = {"id": "arc", "drm_card": "card1", "render_node": "/dev/dri/renderD129", "pci_slot": "0000:03:00.0"}
            with self.assertRaises((ValueError, RuntimeError, OSError)):
                gpu_routing_backend.patch_waydroid_gpu_files(gpu, waydroid_dir=wd, run_pin_script=False)
            self.assertEqual(outside.read_text(encoding="utf-8"), "secret=1\n")

    def test_polkit_agent_passkey_regex_rejects_unicode_and_overflow(self):
        self.assertIsNotNone(polkit_agent._PASSKEY_RE.fullmatch("042199"))
        self.assertIsNone(polkit_agent._PASSKEY_RE.fullmatch("²²²²²²"))
        self.assertIsNone(polkit_agent._PASSKEY_RE.fullmatch("1234567"))
        self.assertIsNone(polkit_agent._PASSKEY_RE.fullmatch(""))


class Wave4TelemetryAndBackendTests(unittest.TestCase):
    def test_metrics_slow_hwmon_cache_avoids_repeated_nvme_reads(self):
        with tempfile.TemporaryDirectory(prefix="selandia-metrics-") as tmp:
            sys_root = Path(tmp) / "sys"
            hw = sys_root / "class/hwmon/hwmon0"
            hw.mkdir(parents=True)
            (hw / "name").write_text("nvme\n", encoding="utf-8")
            (hw / "temp1_input").write_text("41000\n", encoding="utf-8")
            (hw / "temp1_label").write_text("Composite\n", encoding="utf-8")

            now = [100.0]
            sampler = metrics.MetricsSampler(sys_root=sys_root, clock=lambda: now[0], enable_nvidia=False)
            first = sampler._temperatures()
            self.assertEqual(len(first), 1)
            self.assertAlmostEqual(first[0]["celsius"], 41.0)
            # Change underlying NVMe temp within 30s TTL: should return cached value without waking drive.
            (hw / "temp1_input").write_text("55000\n", encoding="utf-8")
            now[0] = 105.0
            second = sampler._temperatures()
            self.assertAlmostEqual(second[0]["celsius"], 41.0)
            # After TTL expiry (30s+), new value is read.
            now[0] = 135.0
            third = sampler._temperatures()
            self.assertAlmostEqual(third[0]["celsius"], 55.0)

    def test_gpu_metrics_parses_gib_and_b_units(self):
        raw = (
            "drm-driver:\txe\n"
            "drm-pdev:\t0000:03:00.0\n"
            "drm-client-id:\t7\n"
            "drm-resident-vram:\t2 GiB\n"
            "drm-resident-gtt:\t512 B\n"
        )
        parsed = gpu_metrics.parse_fdinfo(raw)
        self.assertIsNotNone(parsed)
        self.assertEqual(parsed["memory"]["resident"]["vram"], 2 * (1024 ** 3))
        self.assertEqual(parsed["memory"]["resident"]["gtt"], 512)

    def test_performance_extract_exec_binary_unwraps_wrappers(self):
        self.assertEqual(
            performance_backend._extract_exec_binary("env FOO=1 /usr/bin/gpu-run gamescope -f -- /opt/game/demo --flag"),
            "demo",
        )
        self.assertEqual(
            performance_backend._extract_exec_binary("flatpak run --branch=stable org.example.App"),
            "org.example.app",
        )

    def test_performance_non_game_filter_excludes_protonvpn_keeps_dolphin_emu(self):
        self.assertFalse(performance_backend.is_foreground_game({"app_id": "protonvpn-app", "title": "Proton VPN"}, saved={"app_rules": []}))
        self.assertTrue(performance_backend.is_foreground_game({"app_id": "dolphin-emu", "title": "Dolphin"}, saved={"app_rules": []}))

    def test_performance_manual_lock_persists_across_second_manual_switch(self):
        with tempfile.TemporaryDirectory(prefix="selandia-perf-") as tmp:
            with patch.dict(os.environ, {"XDG_STATE_HOME": tmp, "SELANDIA_PERF_DRY_RUN": "1"}):
                performance_backend.set_mode("gaming", source="auto", auto_rule_active=True, apply_subsystems=False)
                st1 = performance_backend.set_mode("balanced", source="manual", apply_subsystems=False)
                self.assertTrue(st1["manual_lock"])
                st2 = performance_backend.set_mode("eco", source="manual", apply_subsystems=False)
                self.assertTrue(st2["manual_lock"])

    def test_brightness_low_granularity_steps_at_least_one_raw_unit(self):
        with tempfile.TemporaryDirectory(prefix="selandia-bl-") as tmp:
            bl_dir = Path(tmp) / "backlight0"
            bl_dir.mkdir()
            (bl_dir / "brightness").write_text("5\n", encoding="utf-8")
            (bl_dir / "max_brightness").write_text("10\n", encoding="utf-8")
            fake_dev = {
                "id": "backlight:backlight0",
                "backend": "backlight",
                "output": "eDP-1",
                "name": "backlight0",
                "path": bl_dir,
                "percent": 50,
                "max": 10,
                "value": 5,
            }
            with patch.dict(os.environ, {"XDG_RUNTIME_DIR": tmp}), \
                 patch.object(brightness, "_discover", return_value=[fake_dev]):
                res = brightness.step("up", "backlight:backlight0")
                self.assertGreater(res["percent"], 50)
                self.assertEqual(int((bl_dir / "brightness").read_text(encoding="utf-8").strip()), 6)

    def test_live_probe_nmcli_unescape_and_single_line_pipewire(self):
        self.assertEqual(live_probe._unescape_nmcli_field(r"2606\:4700\:4700\:\:1111"), "2606:4700:4700::1111")
        parsed = live_probe.parse_pipewire_conf("context.properties = { default.clock.rate = 96000 default.clock.quantum = 256 }\n")
        self.assertEqual(parsed["default.clock.rate"][0], "96000")
        self.assertEqual(parsed["default.clock.quantum"][0], "256")

    def test_process_backend_rejects_starttime_mismatch(self):
        proc = subprocess.Popen(["sleep", "30"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            fields = io_utils.read_proc_stat_fields(proc.pid)
            self.assertIsNotNone(fields)
            with self.assertRaises((ProcessLookupError, RuntimeError)):
                process_backend.signal_process(proc.pid, starttime=fields[1] + 999999)
            self.assertIsNone(proc.poll())
            # Matching starttime signals and exits cleanly via pidfd_send_signal.
            process_backend.signal_process(proc.pid, starttime=fields[1])
            proc.wait(timeout=3)
            self.assertIsNotNone(proc.poll())
        finally:
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=3)

    def test_gaming_kv_truthy_handles_zero_and_false(self):
        self.assertFalse(gaming_backend._kv_truthy({"fps_only": "0"}, "fps_only"))
        self.assertFalse(gaming_backend._kv_truthy({"full": "false"}, "full"))
        self.assertTrue(gaming_backend._kv_truthy({"fps_only": "1"}, "fps_only"))

    def test_audio_backend_batches_pactl_into_two_calls(self):
        calls: list[list[str]] = []

        def fake_run(args, **_kw):
            calls.append(list(args))
            if args[-1] == "info":
                return subprocess.CompletedProcess(args, 0, stdout=json.dumps({
                    "default_sink_name": "s1", "default_source_name": "src1",
                }), stderr="")
            return subprocess.CompletedProcess(args, 0, stdout=json.dumps({
                "sinks": [{"index": 1, "name": "s1", "description": "Spk", "mute": False, "volume": {"fl": {"value_percent": "50%"}}}],
                "sources": [{"index": 2, "name": "src1", "description": "Mic", "mute": False, "volume": {"fl": {"value_percent": "80%"}}}],
                "sink_inputs": [],
                "source_outputs": [],
                "cards": [],
            }), stderr="")

        with patch.object(subprocess, "run", side_effect=fake_run):
            st = audio_backend.read_state()
        self.assertEqual(len(calls), 2)
        self.assertEqual(st["sinks"][0]["volume"], 50)


class Wave5KdlClipboardAiSteamUiTests(unittest.TestCase):
    def test_kdl_resolver_v2_atoms_numbers_and_diamond_include_cap(self):
        self.assertIs(kdl_resolver.decode_kdl_atom("#true"), True)
        self.assertIs(kdl_resolver.decode_kdl_atom("#false"), False)
        self.assertIsNone(kdl_resolver.decode_kdl_atom("#null"))
        self.assertEqual(kdl_resolver.decode_kdl_atom("1_000"), 1000)
        self.assertEqual(kdl_resolver.decode_kdl_atom("0x1_a"), 26)
        self.assertEqual(kdl_resolver.decode_kdl_atom("0o755"), 0o755)
        self.assertEqual(kdl_resolver.decode_kdl_atom("0b1010"), 10)
        self.assertEqual(kdl_resolver.decode_kdl_atom("+42"), 42)
        self.assertEqual(kdl_resolver.decode_kdl_atom("#inf"), "#inf")

        # Exponential diamond include graph capped without hanging
        with tempfile.TemporaryDirectory(prefix="selandia-diamond-") as tmp:
            base = Path(tmp)
            for lvl in range(12):
                nxt = f"lvl{lvl + 1}.kdl"
                body = f'include #"{nxt}"#\ninclude #"{nxt}"#\n' if lvl < 11 else "gaps 12\n"
                (base / ("config.kdl" if lvl == 0 else f"lvl{lvl}.kdl")).write_text(body, encoding="utf-8")
            idx = kdl_resolver.KdlIndex(base=base)
            self.assertLessEqual(len(idx.included_files), kdl_resolver._MAX_INCLUDE_VISITS)

    def test_desktop_settings_slashdash_and_continuation(self):
        src = (
            '/- \n'
            'disabled-node {\n    inner 1\n}\n'
            'active /- "skipped" "kept" \\\n'
            '    prop=1 /- {\n    dropped 2\n}\n'
            'multi """hello\nworld"""\n'
        )
        nodes = desktop_settings.parse_nodes(src)
        self.assertEqual([n["name"] for n in nodes], ["active", "multi"])
        self.assertEqual(nodes[0]["head"], ["active", '"kept"', "prop=1"])
        self.assertIsNone(nodes[0]["children"])

    def test_config_structured_preserves_siblings_around_single_line_shadow_and_comments(self):
        layout = (
            "layout {\n"
            "    gaps 16\n"
            "    shadow { off }\n"
            "    focus-ring { width 4 }\n"
            "}\n"
            "// trailing brace }\n"
        )
        rendered = config_structured.layout_render(config_structured.layout_parse(layout), orig_text=layout)
        self.assertIn("focus-ring { width 4 }", rendered)
        self.assertIn("gaps 16", rendered)
        self.assertIn("tab-indicator {", rendered)
        self.assertLess(rendered.index("tab-indicator {"), rendered.index("// trailing brace }"))

        games = (
            "window-rule {\n"
            "    /* variable-refresh-rate false */\n"
            '    match app-id="demo"\n'
            "    variable-refresh-rate true\n"
            "}\n"
        )
        toggled = config_structured.games_rules_set_vrr(games, 0, False)
        self.assertIn("/* variable-refresh-rate false */", toggled)
        self.assertIn("variable-refresh-rate false\n}", toggled)

        with self.assertRaises(ValueError):
            config_structured.games_rules_add_rule("", app_id="foo\nbar")
        with self.assertRaises(ValueError):
            config_structured.scx_render("scx_lavd; id")

    def test_shortcuts_ignores_commented_out_includes(self):
        with tempfile.TemporaryDirectory(prefix="selandia-sc-") as tmp:
            root = Path(tmp)
            secret = root / "ignored.kdl"
            secret.write_text('binds { Mod+Z { close-window; } }\n', encoding="utf-8")
            main = root / "binds.kdl"
            main.write_text(
                '/* include "ignored.kdl" */\n'
                '// include "ignored.kdl"\n'
                'binds { Mod+Q { close-window; } }\n',
                encoding="utf-8",
            )
            found = [p.name for p, _t in shortcuts._expand_kdl_files((main,))]
            self.assertEqual(found, ["binds.kdl"])

    def test_clipboard_non_utf8_zero_size_frame_and_thumbnail_hash_invalidation(self):
        with patch.object(subprocess, "run", return_value=subprocess.CompletedProcess(["cliphist", "list"], 0, stdout=b"1\thello \xff world\n", stderr=b"")):
            items = clipboard_menu.read_history()
        self.assertEqual(len(items), 1)
        self.assertEqual(items[0]["id"], "1")
        self.assertIn("\ufffd", items[0]["preview"])

        # Corrupt zero-size Wayland frame must return False immediately (not spin forever)
        with tempfile.TemporaryDirectory(prefix="selandia-wl-") as tmp:
            sock_path = Path(tmp) / "wayland-test"
            srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            srv.bind(str(sock_path))
            srv.listen(1)

            def serve():
                conn, _ = srv.accept()
                try:
                    conn.recv(4096)
                    conn.sendall(struct.pack("<II", 2, 0))  # size=0 (invalid, < 8)
                finally:
                    conn.close()
                    srv.close()

            t = threading.Thread(target=serve, daemon=True)
            t.start()
            with patch.dict(os.environ, {"XDG_RUNTIME_DIR": tmp, "WAYLAND_DISPLAY": "wayland-test"}):
                ok = clipboard_menu._send_paste_virtual_keyboard()
            t.join(timeout=2.0)
            self.assertFalse(ok)

        # Thumbnail PNG tEXt::selandia_hash invalidates stale cached ID after cliphist wipe
        from gi.repository import GdkPixbuf
        pix_red = GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB, False, 8, 4, 4)
        pix_red.fill(0xFF0000FF)
        _, png_red = pix_red.save_to_bufferv("png", [], [])
        pix_blue = GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB, False, 8, 4, 4)
        pix_blue.fill(0x0000FFFF)
        _, png_blue = pix_blue.save_to_bufferv("png", [], [])

        with tempfile.TemporaryDirectory(prefix="selandia-thumb-") as tmp:
            with patch.dict(os.environ, {"XDG_CACHE_HOME": tmp}):
                with patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 0, stdout=bytes(png_red))):
                    p1 = clipboard_menu.decode_thumbnail("77\t[[ binary data 1 KiB png 4x4 ]]", item_id="77")
                self.assertIsNotNone(p1)
                thumb_file = Path(tmp) / "selandia-niri/cliphist-thumbs/77-84x48.png"
                self.assertTrue(thumb_file.is_file())
                # Different raw_line reusing item_id=77 after wipe must miss cache and re-decode blue!
                with patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 0, stdout=bytes(png_blue))) as m_run:
                    p2 = clipboard_menu.decode_thumbnail("77\t[[ binary data 2 KiB png 4x4 ]]", item_id="77")
                self.assertIsNotNone(p2)
                m_run.assert_called_once()
                self.assertEqual(p2.get_pixels()[:3], b"\x00\x00\xff")

    def test_steam_workshop_blocks_ssrf_redirect_non_json_and_vdf_braces(self):
        fake_redirect = MagicMock()
        fake_redirect.status_code = 302
        fake_redirect.headers = {"location": "http://127.0.0.1:8080/secret"}
        fake_redirect.__enter__.return_value = fake_redirect
        fake_redirect.__exit__.return_value = False
        with tempfile.TemporaryDirectory(prefix="selandia-sw-") as tmp:
            with patch.dict(os.environ, {"XDG_CACHE_HOME": tmp}), \
                 patch.object(steam_workshop.requests, "get", return_value=fake_redirect) as m_get:
                res = steam_workshop.download_preview_image("https://images.steamusercontent.com/ugc/1/preview.png")
            self.assertIsNone(res)
            self.assertEqual(m_get.call_count, 1)
            self.assertIs(m_get.call_args.kwargs.get("allow_redirects"), False)

        # Non-JSON HTTP 200 HTML must raise RuntimeError instead of faking success
        fake_resp = MagicMock()
        fake_resp.status_code = 200
        fake_resp.url = steam_workshop.SUBSCRIBE_URL
        fake_resp.text = "<html>temporary error</html>"
        fake_resp.json.side_effect = ValueError("not json")
        fake_client = MagicMock()
        fake_client.__enter__.return_value = fake_client
        fake_client.__exit__.return_value = False
        fake_client.post.return_value = fake_resp
        with patch.object(steam_workshop, "_http_session", return_value=(fake_client, {"cookies": {"sessionid": "abc"}})):
            with self.assertRaises(RuntimeError):
                steam_workshop.subscribe_item("12345")

        # Quote-aware ACF parser preserves values containing braces
        acf = (
            '"AppWorkshop"\n{\n'
            '  "WorkshopItemsInstalled"\n  {\n'
            '    "111"\n    {\n      "title" "hello } { world"\n      "size" "4096"\n    }\n'
            '    "222"\n    {\n      "size" "8192"\n    }\n'
            '  }\n}\n'
        )
        items = steam_workshop._parse_acf_section_items(acf, "WorkshopItemsInstalled")
        self.assertEqual(items["111"]["size"], "4096")
        self.assertEqual(items["222"]["size"], "8192")

    def test_ai_backend_bounded_stream_line_and_ai_store_hardening(self):
        class HugeLineResp:
            def __init__(self):
                self.read_sizes: list[int] = []
            def __enter__(self):
                return self
            def __exit__(self, *_a):
                return False
            def readline(self, limit=-1):
                self.read_sizes.append(limit)
                return b"x" * limit

        resp = HugeLineResp()
        fake_opener = MagicMock()
        fake_opener.open.return_value = resp
        settings = {"provider": "ollama", "endpoint": "http://localhost:11434", "model": "qwen", "api_key_env": ""}
        with patch.object(ai_backend.request, "build_opener", return_value=fake_opener):
            with self.assertRaises(ValueError):
                ai_backend.chat_stream([{"role": "user", "content": "hi"}], settings, lambda _c: None)
        self.assertEqual(resp.read_sizes, [ai_backend.MAX_RESPONSE + 1])

        with tempfile.TemporaryDirectory(prefix="selandia-ai-") as tmp:
            with patch.dict(os.environ, {"XDG_STATE_HOME": tmp}):
                ws = ai_store.load()
                with self.assertRaises(ValueError):
                    ai_store.profile(ws, "no-such-profile")
                with self.assertRaises(ValueError):
                    ai_store.select_chat("no-such-chat")
                # Trailing slash in settings + control chars in prompt both succeed cleanly
                dirty_settings = dict(settings, endpoint="http://localhost:11434/")
                saved = ai_store.append_turn("ollama", None, dirty_settings, [], "hi\x1b[31m\x00world", "ok")
                conv = saved["conversations"][0]
                self.assertNotIn("\x1b", conv["title"])
                self.assertNotIn("\x00", conv["title"])
                self.assertEqual(conv["settings"]["endpoint"], "http://localhost:11434")

    def test_capability_registry_rolls_back_on_exception_and_omni_monitor_refcount(self):
        with tempfile.TemporaryDirectory(prefix="selandia-cap-") as tmp:
            with patch.dict(os.environ, {"XDG_STATE_HOME": tmp}):
                frontend_state.clear_cache()
                frontend_state.set_value("desktop.island_clock_24h", True)
                frontend_state.set_value("prefs.clock_24h", True)
                with patch.object(system_tweaks_backend, "notify_bar_prefs_changed", side_effect=RuntimeError("boom")):
                    with self.assertRaises(RuntimeError):
                        capability_registry.apply_value("desktop.island_clock_24h", False, installed_pkgs={"eww"})
                self.assertIs(frontend_state.get("desktop.island_clock_24h"), True)
                self.assertIs(frontend_state.get("prefs.clock_24h"), True)

        reg = omni_ui.LiveBindingRegistry()
        fake_mon = MagicMock()
        fake_gfile = MagicMock()
        fake_gfile.monitor_file.return_value = fake_mon
        with patch.object(omni_ui.Gio.File, "new_for_path", return_value=fake_gfile):
            reg._retain_monitor("/tmp/shared.conf", "k1")
            reg._retain_monitor("/tmp/shared.conf", "k1")
            reg._retain_monitor("/tmp/shared.conf", "k2")
            reg._release_monitor("/tmp/shared.conf", "k1")
            # One k1 reference MUST remain active!
            self.assertIn("k1", reg._monitors["/tmp/shared.conf"][2])
            self.assertEqual(reg._monitors["/tmp/shared.conf"][2]["k1"], 1)
            fake_mon.cancel.assert_not_called()
            reg._release_monitor("/tmp/shared.conf", "k1")
            self.assertNotIn("k1", reg._monitors["/tmp/shared.conf"][2])
            reg._release_monitor("/tmp/shared.conf", "k2")
            self.assertNotIn("/tmp/shared.conf", reg._monitors)
            fake_mon.cancel.assert_called_once()


if __name__ == "__main__":
    unittest.main()
