"""Arch Linux & Niri 26.04 three-pass audit compliance tests (P0-S1, P1-N1..N3, P2-N4..N9, P2-A8, P3-N10)."""
from __future__ import annotations

import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
NIRI = ROOT / "niri"
sys.path.insert(0, str(NIRI / "shell"))

import appearance
import bar_backend
import desktop_settings
import reload_components
import shortcuts
import system_settings
import ui_assets

_DEPLOY_SPEC = importlib.util.spec_from_file_location("deploy_compliance", ROOT / "tools/deploy.py")
deploy = importlib.util.module_from_spec(_DEPLOY_SPEC)
_DEPLOY_SPEC.loader.exec_module(deploy)


class NiriComplianceTests(unittest.TestCase):
    def test_p0_s1_swaync_canonical_systemd_dropin_and_target_wiring(self):
        target_text = (ROOT / "systemd/selandia-niri.target").read_text(encoding="utf-8")
        self.assertIn("swaync.service", target_text)
        self.assertNotIn("selandia-niri@notifications.service", target_text)

        dropin_tpl = ROOT / "systemd/swaync.service.d/10-selandia.conf.in"
        self.assertTrue(dropin_tpl.is_file())
        tpl_text = dropin_tpl.read_text(encoding="utf-8")
        self.assertIn("ExecStart=\nExecStart=@COMPONENTS@ notifications", tpl_text)
        self.assertIn("PartOf=selandia-niri.target", tpl_text)
        self.assertIn("ConditionEnvironment=WAYLAND_DISPLAY", tpl_text)

        self.assertIn("systemd/user/swaync.service.d/10-selandia.conf", deploy.MANAGED_PATHS)
        self.assertIn("systemd/swaync.service.d/10-selandia.conf.in", deploy.REQUIRED_SOURCES)
        desired = deploy.desired()
        self.assertIn("systemd/user/swaync.service.d/10-selandia.conf", desired)
        rendered_dropin = desired["systemd/user/swaync.service.d/10-selandia.conf"]["text"]
        self.assertIn("ExecStart=\nExecStart=", rendered_dropin)
        self.assertIn("notifications", rendered_dropin)
        self.assertNotIn("@COMPONENTS@", rendered_dropin)

        self.assertEqual(reload_components.unit_name("notifications"), "swaync.service")
        self.assertEqual(system_settings.MANAGED_UNITS["notifications"], ("swaync.service",))
        import session_settings
        self.assertIn("swaync.service", session_settings.UNITS)
        self.assertTrue(session_settings.managed_relative("systemd/user/swaync.service"))
        self.assertTrue(session_settings.managed_relative("systemd/user/selandia-niri@notifications.service"))
        self.assertIn('unit="swaync.service"', (ROOT / "check.sh").read_text(encoding="utf-8"))
        self.assertIn('"swaync.service"', (ROOT / "tools/smoke.py").read_text(encoding="utf-8"))

    def test_p1_n1_media_system_binds_remove_dead_poweroff_and_use_native_power_on_monitors(self):
        text = (NIRI / "conf/binds/media-system.kdl").read_text(encoding="utf-8")
        self.assertNotIn("XF86PowerOff", text)
        self.assertNotIn('spawn "niri" "msg" "action" "power-on-monitors"', text)
        match = re.search(r"(?m)^\s*Mod\+Ctrl\+F12\b.*$", text)
        self.assertIsNotNone(match)
        line = match.group(0)
        self.assertIn("{ power-on-monitors; }", line)
        self.assertNotIn("allow-when-locked", line)

        by_key = {row["keys"]: row for row in shortcuts.load_shortcuts()}
        self.assertNotIn("XF86PowerOff", by_key)
        self.assertIn("Super+Ctrl+F12", by_key)
        self.assertEqual(by_key["Super+Ctrl+F12"]["description"], ("Wake display output", "恢复显示输出"))
        self.assertEqual(by_key["Super+Ctrl+F12"]["category"], ("Displays", "显示器"))

    def test_p1_n2_systemd_units_ordering_and_wayland_display_condition(self):
        target = (ROOT / "systemd/selandia-niri.target").read_text(encoding="utf-8")
        self.assertRegex(target, r"(?m)^Requisite=.*\bgraphical-session\.target\b")
        self.assertRegex(target, r"(?m)^After=.*\bgraphical-session\.target\b")

        for rel in ("systemd/selandia-niri@.service.in", "systemd/selandia-lock@.service.in"):
            unit_text = (ROOT / rel).read_text(encoding="utf-8")
            self.assertRegex(unit_text, r"(?m)^ConditionEnvironment=WAYLAND_DISPLAY$", rel)

        if shutil.which("systemd-analyze"):
            with tempfile.TemporaryDirectory(prefix="selandia-systemd-verify-") as tmp:
                cfg = Path(tmp) / "config"
                user_dir = cfg / "systemd/user"
                user_dir.mkdir(parents=True)
                with patch.object(deploy, "CONFIG", cfg):
                    desired = deploy.desired()
                for rel, spec in desired.items():
                    if not rel.startswith("systemd/user/"):
                        continue
                    dest = cfg / rel
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    if "link" in spec:
                        dest.symlink_to(spec["link"])
                    else:
                        dest.write_text(spec["text"], encoding="utf-8")
                # Provide benign stubs for ExecStart binaries referenced by rendered units inside temp verify dir.
                components = cfg / "niri/scripts/components"
                components.parent.mkdir(parents=True, exist_ok=True)
                components.write_text("#!/usr/bin/env bash\nexit 0\n", encoding="utf-8")
                components.chmod(0o755)
                lock_client = cfg / "niri/shell/lock_client.py"
                lock_client.parent.mkdir(parents=True, exist_ok=True)
                lock_client.write_text("#!/usr/bin/env python3\n", encoding="utf-8")
                lock_client.chmod(0o755)
                # Copy upstream swaync.service when present so drop-in merges cleanly during verification.
                upstream_swaync = Path("/usr/lib/systemd/user/swaync.service")
                verify_units = [
                    str(user_dir / "selandia-niri.target"),
                    str(user_dir / "selandia-niri@waybar.service"),
                    str(user_dir / "selandia-lock@wayland-1.service"),
                ]
                if upstream_swaync.is_file():
                    shutil.copy2(upstream_swaync, user_dir / "swaync.service")
                    verify_units.append(str(user_dir / "swaync.service"))
                env = {**os.environ, "XDG_CONFIG_HOME": str(cfg)}
                res = subprocess.run(
                    ["systemd-analyze", "--user", "verify", *verify_units],
                    capture_output=True, text=True, env=env, timeout=10,
                )
                combined = (res.stdout + "\n" + res.stderr).strip()
                # Ignore unrelated host units; assert zero errors on our verified units.
                our_errors = [
                    ln for ln in combined.splitlines()
                    if any(tok in ln for tok in ("selandia-niri", "selandia-lock", "swaync.service", "10-selandia.conf"))
                    and ("Failed" in ln or "invalid" in ln.lower() or "unknown" in ln.lower() or "more than one" in ln.lower())
                ]
                self.assertEqual(our_errors, [], combined)

    def test_p1_n3_focus_follows_mouse_lives_in_desktop_settings_and_toggles_cleanly(self):
        input_kdl = (NIRI / "conf/input.kdl").read_text(encoding="utf-8")
        active_input_lines = [
            ln.strip() for ln in input_kdl.splitlines()
            if ln.strip() and not ln.strip().startswith("//")
        ]
        self.assertFalse(any("focus-follows-mouse" in ln for ln in active_input_lines))

        desk_kdl = (NIRI / "conf/desktop-settings.kdl").read_text(encoding="utf-8")
        self.assertIn('focus-follows-mouse max-scroll-amount="0%"', desk_kdl)

        with tempfile.TemporaryDirectory(prefix="selandia-ffm-") as tmp:
            root = Path(tmp)
            base = root / "niri"
            shutil.copytree(NIRI, base, ignore=shutil.ignore_patterns("__pycache__", "*.pyc", "assets"))
            state_file = root / "state/desktop-settings.json"
            with patch.dict(os.environ, {k: v for k, v in os.environ.items() if k != "NIRI_SOCKET"}, clear=True):
                # Initial state: focus_from_source is False, default managed focus_follows_mouse is True.
                st0 = desktop_settings.read_state(base=base, state_path=state_file)
                self.assertFalse(st0["focus_from_source"])
                self.assertTrue(st0["settings"]["focus_follows_mouse"])

                # Saving input group first preserves default focus-follows-mouse without rejecting default file.
                input_vals = {k: st0["settings"][k] for k in desktop_settings.GROUPS["input"]}
                input_vals["keyboard_repeat_delay"] = 260
                st_in = desktop_settings.apply_settings("input", input_vals, base=base, state_path=state_file)
                self.assertTrue(st_in["settings"]["focus_follows_mouse"])
                self.assertIn("focus-follows-mouse", (base / "conf/desktop-settings.kdl").read_text(encoding="utf-8"))

                # Toggling focus_follows_mouse OFF succeeds and removes the directive cleanly.
                desk_vals = {k: st_in["settings"][k] for k in desktop_settings.GROUPS["desktop"]}
                desk_vals["focus_follows_mouse"] = False
                st_off = desktop_settings.apply_settings("desktop", desk_vals, base=base, state_path=state_file)
                self.assertFalse(st_off["settings"]["focus_follows_mouse"])
                self.assertNotIn("focus-follows-mouse", (base / "conf/desktop-settings.kdl").read_text(encoding="utf-8"))

                # Toggling focus_follows_mouse back ON emits max-scroll-amount="0%" and validates cleanly.
                desk_vals["focus_follows_mouse"] = True
                st_on = desktop_settings.apply_settings("desktop", desk_vals, base=base, state_path=state_file)
                self.assertTrue(st_on["settings"]["focus_follows_mouse"])
                self.assertIn('focus-follows-mouse max-scroll-amount="0%"',
                              (base / "conf/desktop-settings.kdl").read_text(encoding="utf-8"))

                if shutil.which("niri"):
                    for cfg in ("config.kdl", "preview.kdl"):
                        res = subprocess.run(["niri", "validate", "-c", str(base / cfg)],
                                             capture_output=True, text=True, timeout=6)
                        self.assertEqual(res.returncode, 0, res.stderr)

    def test_p2_n4_theme_kdl_omits_non_merging_struts_and_duplicate_focus_ring_width(self):
        kdl = appearance.render_files(appearance.DEFAULTS, base=NIRI)["theme.kdl"]
        self.assertNotIn("struts", kdl)
        focus_section = kdl.split("focus-ring {", 1)[1].split("}", 1)[0]
        self.assertNotIn("width", focus_section)
        self.assertIn("recent-windows {", kdl)

    def test_p2_n5_recent_windows_explicitly_scopes_to_alt_binds(self):
        text = (NIRI / "conf/binds/windows.kdl").read_text(encoding="utf-8")
        self.assertIn("recent-windows {", text)
        rw_block = text.split("recent-windows {", 1)[1]
        for key in ("Alt+Tab", "Alt+Shift+Tab", "Alt+grave", "Alt+Shift+grave"):
            self.assertIn(key, rw_block)
        for forbidden in ("Mod+Tab", "Mod+Shift+Tab", "Mod+grave", "Mod+Shift+grave"):
            self.assertNotIn(forbidden, rw_block)

        by_key = {row["keys"]: row for row in shortcuts.load_shortcuts()}
        self.assertIn("Alt+Tab", by_key)
        self.assertEqual(by_key["Alt+Tab"]["category"], ("Windows", "窗口"))
        self.assertIn("Alt+grave", by_key)
        self.assertEqual(by_key["Alt+grave"]["description"], ("Next window of current app", "当前应用的下一个窗口"))

    def test_p2_n6_include_order_and_layer_rules_cleanup(self):
        for rel in ("config.kdl", "preview.kdl"):
            text = (NIRI / rel).read_text(encoding="utf-8")
            win_pos = text.index('include "conf/windows.kdl"')
            theme_pos = text.index('include optional=true "theme/theme.kdl"')
            self.assertGreater(theme_pos, win_pos, f"{rel} must include theme/theme.kdl after conf/windows.kdl")

        layers = (NIRI / "conf/layer-rules.kdl").read_text(encoding="utf-8")
        blur_rule = layers.split('match namespace="^(launcher|anyrun|selandia-.*)$"', 1)[1].split("\n}", 1)[0]
        self.assertIn('exclude namespace="^(selandia-bar-.*|selandia-island)$"', blur_rule)
        self.assertNotIn('match namespace="^(launcher|anyrun)$"', layers)
        self.assertIn("wallpaper-crossfade", layers)

    def test_p2_n8_games_rule_removes_redundant_cs2_and_gamescope_from_vrr_on_rule(self):
        text = (NIRI / "conf/window-rules-games.kdl").read_text(encoding="utf-8")
        rules = text.split("window-rule {")[1:]
        first_rule = rules[0].split("\n}", 1)[0]
        self.assertNotIn("cs2", first_rule)
        self.assertNotIn("gamescope", first_rule)
        self.assertIn("steam_app_", first_rule)
        # Dedicated VRR-off rule for cs2 and gamescope remains intact.
        self.assertTrue(any("cs2|gamescope" in r and "variable-refresh-rate false" in r for r in rules[1:]))

    def test_p2_n9_swaync_config_sets_user_css_priority_and_drops_unused_mpris(self):
        raw = json.loads((NIRI / "swaync/config.json").read_text(encoding="utf-8"))
        self.assertEqual(raw.get("cssPriority"), "user")
        self.assertNotIn("mpris", raw.get("widget-config", {}))

        rendered = ui_assets.render(base=NIRI)["swaync.json"]
        self.assertEqual(rendered.get("cssPriority"), "user")
        self.assertNotIn("mpris", rendered.get("widget-config", {}))

    def test_p2_a8_desktop_volume_up_respects_persisted_audio_overamp_state(self):
        with tempfile.TemporaryDirectory(prefix="selandia-overamp-script-") as tmp:
            root = Path(tmp)
            fake_bin = root / "bin"
            fake_bin.mkdir()
            log_file = root / "wpctl.jsonl"
            for cmd in ("bash", "dirname", "python3"):
                (fake_bin / cmd).symlink_to(shutil.which(cmd))
            wpctl = fake_bin / "wpctl"
            wpctl.write_text(
                f"#!{sys.executable}\n"
                "import json, os, sys\n"
                "with open(os.environ['WPCTL_LOG'], 'a') as f:\n"
                "    f.write(json.dumps(sys.argv[1:]) + '\\n')\n"
                "if sys.argv[1:2] == ['get-volume']:\n"
                "    print('Volume: 0.50')\n",
                encoding="utf-8",
            )
            wpctl.chmod(0o755)
            notify_send = fake_bin / "notify-send"
            notify_send.write_text("#!/usr/bin/env bash\nexit 0\n", encoding="utf-8")
            notify_send.chmod(0o755)

            state_dir = root / "state/selandia-niri"
            state_dir.mkdir(parents=True)
            overamp_file = state_dir / "audio_overamp.json"

            def run_vol_up():
                log_file.unlink(missing_ok=True)
                env = {
                    **os.environ,
                    "PATH": str(fake_bin),
                    "XDG_STATE_HOME": str(root / "state"),
                    "XDG_RUNTIME_DIR": str(root / "runtime"),
                    "WPCTL_LOG": str(log_file),
                }
                res = subprocess.run(
                    ["/usr/bin/bash", str(NIRI / "scripts/desktop"), "volume", "up"],
                    env=env, capture_output=True, text=True, timeout=5,
                )
                self.assertEqual(res.returncode, 0, res.stderr)
                calls = [json.loads(ln) for ln in log_file.read_text(encoding="utf-8").splitlines()]
                return calls[0]

            # 1. Missing state file -> default 1.0 cap
            self.assertEqual(run_vol_up(), ["set-volume", "-l", "1.0", "@DEFAULT_AUDIO_SINK@", "5%+"])

            # 2. Disabled state -> 1.0 cap
            overamp_file.write_text(json.dumps({"enabled": False, "max_percent": 100, "limit": 1.0}), encoding="utf-8")
            self.assertEqual(run_vol_up(), ["set-volume", "-l", "1.0", "@DEFAULT_AUDIO_SINK@", "5%+"])

            # 3. Enabled overamp -> 1.5 cap
            overamp_file.write_text(json.dumps({"enabled": True, "max_percent": 150, "limit": 1.5}), encoding="utf-8")
            self.assertEqual(run_vol_up(), ["set-volume", "-l", "1.5", "@DEFAULT_AUDIO_SINK@", "5%+"])

            # 4. Corrupt JSON -> safe fallback to 1.0 cap
            overamp_file.write_text("{broken true 150", encoding="utf-8")
            self.assertEqual(run_vol_up(), ["set-volume", "-l", "1.0", "@DEFAULT_AUDIO_SINK@", "5%+"])

        rendered, _ = bar_backend.render([("DP-1", 1920)], size=12)
        self.assertIn('\\"volume_max\\": 100', rendered)
        self.assertIn("state.volume_max == 150 ? 150 : 100", rendered)

    def test_p3_n10_bar_backend_eliminates_eww_gtkstack_warnings(self):
        rendered, names = bar_backend.render([("DP-1", 1920)], size=12)
        self.assertEqual(len(names), 3)
        self.assertNotIn("(stack ", rendered)
        # All 6 island modes + cover/progress toggles remain wired via mutually exclusive :visible bindings.
        for expr in (
            'state.kind == "idle"',
            'state.kind == "media"',
            'state.kind == "volume" || state.kind == "brightness"',
            'state.kind == "notification"',
            'state.kind == "tray"',
            'state.kind == "perf"',
            'state.cover != ""',
            'state.cover == ""',
            'state.has_progress',
            '!state.has_progress',
        ):
            self.assertIn(expr, rendered)

    @unittest.skipUnless(shutil.which("niri"), "installed Niri parser required")
    def test_repo_niri_configs_validate_with_real_niri(self):
        for cfg in ("config.kdl", "preview.kdl"):
            res = subprocess.run(["niri", "validate", "-c", str(NIRI / cfg)],
                                 capture_output=True, text=True, timeout=6)
            self.assertEqual(res.returncode, 0, f"{cfg}: {res.stderr}")

    def test_native_dbus_replacements_and_wlr_portal_consistency(self):
        # Media binds use native D-Bus via scripts/desktop media, zero playerctl dependency
        media_binds = (NIRI / "conf/binds/media-system.kdl").read_text(encoding="utf-8")
        self.assertNotIn("playerctl", media_binds)
        self.assertIn(r'scripts/desktop\" media play-pause', media_binds)
        self.assertIn(r'scripts/desktop\" media next', media_binds)
        self.assertIn(r'scripts/desktop\" media stop', media_binds)

        by_key = {row["keys"]: row for row in shortcuts.load_shortcuts()}
        self.assertEqual(by_key["Super+Shift+P"]["category"], ("Media", "媒体"))
        self.assertEqual(by_key["Super+Shift+P"]["description"], ("Play or pause", "播放或暂停"))
        self.assertEqual(by_key["Super+Shift+N"]["description"], ("Next track", "下一曲"))
        self.assertEqual(by_key["XF86AudioStop"]["description"], ("Stop playback", "停止播放"))

        # packages.txt and check.sh drop playerctl, bluez-utils, brightnessctl, xdg-desktop-portal-gnome
        pkg_lines = {ln.split("#", 1)[0].strip() for ln in (ROOT / "packages.txt").read_text(encoding="utf-8").splitlines()}
        self.assertIn("xdg-desktop-portal-wlr", pkg_lines)
        self.assertIn("xdg-desktop-portal-gtk", pkg_lines)
        self.assertIn("bluez", pkg_lines)
        for removed in ("playerctl", "bluez-utils", "brightnessctl", "xdg-desktop-portal-gnome", "nautilus"):
            self.assertNotIn(removed, pkg_lines)

        check_text = (ROOT / "check.sh").read_text(encoding="utf-8")
        self.assertIn("xdg-desktop-portal-wlr", check_text)
        for removed in ("xdg-desktop-portal-gnome", "playerctl", "bluetoothctl", "brightnessctl"):
            self.assertNotIn(removed, check_text)

        # WLR portal config is managed by deploy.py and matches niri-portals.conf
        self.assertIn("xdg-desktop-portal-wlr/config", deploy.MANAGED_PATHS)
        self.assertIn("portals/xdg-desktop-portal-wlr.conf", deploy.REQUIRED_SOURCES)
        self.assertIn("xdg-desktop-portal-wlr/config", deploy.desired())
        portal_conf = (ROOT / "portals/niri-portals.conf").read_text(encoding="utf-8")
        self.assertIn("default=gtk;", portal_conf)
        self.assertIn("org.freedesktop.impl.portal.ScreenCast=wlr;", portal_conf)
        self.assertNotIn("gnome;", portal_conf)


if __name__ == "__main__":
    unittest.main()
