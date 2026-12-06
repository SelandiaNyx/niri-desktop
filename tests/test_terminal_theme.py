"""Unit and integration tests for Selandia Miku 01 terminal & CLI theming (isolated temp trees only)."""
from __future__ import annotations

import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "niri/shell"))

import appearance
import terminal_theme
from theme_palettes import _contrast


class TerminalThemeTests(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="selandia-term-test-"))
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.home = self.tmp / "home"
        self.config = self.home / ".config"
        self.state = self.tmp / "state/terminal-theme.json"
        self.home.mkdir(parents=True)
        self.config.mkdir(parents=True)

    def test_alacritty_aaa_ansi_and_drafting_tokens_across_all_presets(self):
        chromatic = ("red", "green", "yellow", "blue", "magenta", "cyan")
        for preset in appearance.PRESETS:
            for mode in ("dark", "light"):
                for eye in ("comfort", "night_warm"):
                    with self.subTest(preset=preset, mode=mode, eye=eye):
                        settings = {"preset": preset, "color_mode": mode, "eye_care": eye}
                        toml_text = appearance.render_files(settings)["alacritty.toml"]
                        parsed = tomllib.loads(toml_text)
                        self.assertEqual(parsed["window"]["padding"], {"x": 13, "y": 8})
                        self.assertTrue(parsed["window"]["dynamic_padding"])
                        self.assertEqual(parsed["font"]["offset"], {"x": 0, "y": 2})
                        self.assertEqual(parsed["font"]["glyph_offset"], {"x": 0, "y": 1})
                        self.assertTrue(parsed["font"]["builtin_box_drawing"])
                        self.assertEqual(parsed["cursor"]["style"]["shape"], "Beam")
                        self.assertEqual(parsed["cursor"]["style"]["blinking"], "On")
                        self.assertEqual(parsed["cursor"]["thickness"], 0.15)
                        self.assertFalse(parsed["colors"]["draw_bold_text_with_bright_colors"])
                        self.assertFalse(parsed["colors"]["transparent_background_colors"])

                        colors = parsed["colors"]
                        bg = colors["primary"]["background"]
                        ink = colors["primary"]["foreground"]
                        normal = colors["normal"]
                        bright = colors["bright"]
                        self.assertEqual(len({normal[k] for k in chromatic}), 6)
                        for slot in chromatic:
                            self.assertGreaterEqual(_contrast(normal[slot], bg), 7.0)
                            self.assertGreaterEqual(_contrast(bright[slot], bg), 7.0)
                            self.assertGreaterEqual(_contrast(bright[slot], bg), _contrast(normal[slot], bg) - 0.01)
                        dim_ratio = _contrast(bright["black"], bg)
                        self.assertGreaterEqual(dim_ratio, 4.5)
                        self.assertLess(dim_ratio, 6.0)
                        self.assertEqual(colors["selection"]["text"], ink)
                        self.assertNotEqual(colors["selection"]["background"], colors["cursor"]["cursor"])
                        self.assertGreaterEqual(_contrast(colors["selection"]["text"], colors["selection"]["background"]), 7.0)
                        self.assertGreaterEqual(_contrast(colors["search"]["matches"]["foreground"], colors["search"]["matches"]["background"]), 7.0)
                        self.assertGreaterEqual(_contrast(colors["footer_bar"]["foreground"], colors["footer_bar"]["background"]), 7.0)
                        self.assertGreaterEqual(_contrast(colors["hints"]["end"]["foreground"], colors["hints"]["end"]["background"]), 7.0)

        reduced = tomllib.loads(appearance.render_files({"preset": "miku_blueprint", "reduced_motion": True})["alacritty.toml"])
        self.assertEqual(reduced["cursor"]["style"]["blinking"], "Off")

    def test_dynamic_renderers_follow_preset_and_color_mode(self):
        dark_btop = terminal_theme.render_btop_theme({"preset": "miku_blueprint", "color_mode": "dark"})
        light_btop = terminal_theme.render_btop_theme({"preset": "miku_blueprint", "color_mode": "light"})
        sakura_btop = terminal_theme.render_btop_theme({"preset": "miku_sakura", "color_mode": "dark"})
        self.assertIn('theme[main_bg]=""', dark_btop)
        self.assertNotEqual(dark_btop, light_btop)
        self.assertNotEqual(dark_btop, sakura_btop)

        dark_tokens = terminal_theme.palette_tokens({"preset": "miku_blueprint", "color_mode": "dark"})
        for box in ("cpu_box", "mem_box", "net_box", "proc_box"):
            self.assertIn(f'theme[{box}]="{dark_tokens["hair_strong"]}"', dark_btop)
        self.assertIn(f'theme[div_line]="{dark_tokens["hair"]}"', dark_btop)
        self.assertIn(f'theme[download_mid]="{dark_tokens["teal"]}"', dark_btop)
        self.assertIn(f'theme[upload_mid]="{dark_tokens["crimson"]}"', dark_btop)

        dark_cava = terminal_theme.render_cava_theme({"preset": "miku_blueprint", "color_mode": "dark"})
        light_cava = terminal_theme.render_cava_theme({"preset": "miku_blueprint", "color_mode": "light"})
        glacier_cava = terminal_theme.render_cava_theme({"preset": "glacier", "color_mode": "light"})
        self.assertIn("background = default", dark_cava)
        self.assertIn("gradient = 1", dark_cava)
        self.assertIn("gradient_color_1 = '#216461'", dark_cava)
        self.assertIn("gradient_color_2 = '#39c5bb'", dark_cava)
        self.assertIn(f"gradient_color_4 = '{dark_tokens['crimson']}'", dark_cava)
        self.assertNotEqual(dark_cava, light_cava)
        self.assertNotEqual(light_cava, glacier_cava)

    def test_apply_creates_files_0600_journal_valid_shell_syntax_and_restores_cleanly(self):
        bashrc = self.home / ".bashrc"
        original_bashrc = (
            "# User aliases\n"
            "alias ll='ls -la'\n"
            "export EDITOR=nvim\n"
            "if [[ -z ${NO_FISH:-} ]]; then\n"
            "    true\n"
            "fi\n"
        )
        bashrc.write_text(original_bashrc, encoding="utf-8")

        result = terminal_theme.apply(
            {"preset": "miku_blueprint", "color_mode": "dark"},
            config_home=self.config,
            home_dir=self.home,
            state_path=self.state,
            reload=False,
        )
        self.assertTrue(result["applied"])
        self.assertTrue(self.state.is_file())
        self.assertEqual(stat.S_IMODE(self.state.stat().st_mode), 0o600)

        fish_conf = self.config / terminal_theme.FISH_CONF_REL
        fish_colors = self.config / terminal_theme.FISH_COLORS_REL
        bash_script = self.config / terminal_theme.BASH_SCRIPT_REL
        btop_theme = self.config / terminal_theme.BTOP_THEME_REL
        btop_conf = self.config / terminal_theme.BTOP_CONF_REL
        cava_theme = self.config / terminal_theme.CAVA_THEME_REL
        cava_conf = self.config / terminal_theme.CAVA_CONF_REL
        alacritty_conf = self.config / terminal_theme.ALACRITTY_CONF_REL

        for path in (fish_conf, fish_colors, bash_script, btop_theme, btop_conf, cava_theme, cava_conf, alacritty_conf):
            self.assertTrue(path.is_file(), f"Missing generated file: {path}")

        # Verify alacritty delegation TOML parses cleanly
        parsed_alacritty = tomllib.loads(alacritty_conf.read_text(encoding="utf-8"))
        self.assertEqual(parsed_alacritty["general"]["import"], ["~/.config/niri/theme/alacritty.toml"])

        # Verify fish -n and bash -n syntax
        if shutil.which("fish"):
            for script in (fish_conf, fish_colors):
                proc = subprocess.run(["fish", "-n", str(script)], capture_output=True, text=True, timeout=5)
                self.assertEqual(proc.returncode, 0, f"fish -n failed for {script}: {proc.stderr}")
        if shutil.which("bash"):
            for script in (bash_script, bashrc):
                proc = subprocess.run(["bash", "-n", str(script)], capture_output=True, text=True, timeout=5)
                self.assertEqual(proc.returncode, 0, f"bash -n failed for {script}: {proc.stderr}")

        # Verify bashrc preserves all existing content and appends marker block at end
        updated_bashrc = bashrc.read_text(encoding="utf-8")
        self.assertTrue(updated_bashrc.startswith(original_bashrc.rstrip("\n")))
        self.assertIn(terminal_theme.BASHRC_MARKER_START, updated_bashrc)
        self.assertIn(terminal_theme.BASHRC_MARKER_END, updated_bashrc)

        # Idempotent re-apply with another preset keeps original backup intact
        terminal_theme.apply(
            {"preset": "miku_sakura", "color_mode": "light"},
            config_home=self.config,
            home_dir=self.home,
            state_path=self.state,
            reload=False,
        )
        self.assertEqual(bashrc.read_text(encoding="utf-8").count(terminal_theme.BASHRC_MARKER_START), 1)

        # User appends a custom alias after our apply; restore must preserve it!
        bashrc.write_text(bashrc.read_text(encoding="utf-8") + "alias gs='git status'\n", encoding="utf-8")

        restored = terminal_theme.restore(
            config_home=self.config,
            home_dir=self.home,
            state_path=self.state,
            reload=False,
        )
        self.assertTrue(restored["restored"])
        self.assertFalse(self.state.exists())
        for path in (fish_conf, fish_colors, bash_script, btop_theme, btop_conf, cava_theme, cava_conf, alacritty_conf):
            self.assertFalse(path.exists(), f"File should have been removed on restore: {path}")
        final_bashrc = bashrc.read_text(encoding="utf-8")
        self.assertNotIn(terminal_theme.BASHRC_MARKER_START, final_bashrc)
        self.assertIn("alias ll='ls -la'", final_bashrc)
        self.assertIn("alias gs='git status'", final_bashrc)

    def test_existing_btop_cava_and_alacritty_configs_are_preserved_non_destructively(self):
        btop_conf = self.config / terminal_theme.BTOP_CONF_REL
        cava_conf = self.config / terminal_theme.CAVA_CONF_REL
        alacritty_conf = self.config / terminal_theme.ALACRITTY_CONF_REL
        btop_conf.parent.mkdir(parents=True)
        cava_conf.parent.mkdir(parents=True)
        alacritty_conf.parent.mkdir(parents=True)

        orig_btop = '# User btop\nupdate_ms = 500\ncolor_theme = "nord"\nrounded_corners = true\nproc_sorting = "memory"\n'
        orig_cava = "[general]\nframerate = 120\nbar_width = 4\n\n[color]\n; comment\ntheme = 'solarized_dark'\n\n[eq]\n1 = 1\n"
        orig_alacritty = "[font]\nsize = 15\n"
        btop_conf.write_text(orig_btop, encoding="utf-8")
        cava_conf.write_text(orig_cava, encoding="utf-8")
        alacritty_conf.write_text(orig_alacritty, encoding="utf-8")

        terminal_theme.apply(
            {"preset": "miku_cyber", "color_mode": "dark"},
            config_home=self.config,
            home_dir=self.home,
            state_path=self.state,
            reload=False,
        )

        # User's pre-existing alacritty.toml must NOT be touched
        self.assertEqual(alacritty_conf.read_text(encoding="utf-8"), orig_alacritty)
        # btop keeps user keys and updates managed ones
        btop_after = btop_conf.read_text(encoding="utf-8")
        self.assertIn("update_ms = 500", btop_after)
        self.assertIn('proc_sorting = "memory"', btop_after)
        self.assertIn('color_theme = "selandia-miku"', btop_after)
        self.assertIn("rounded_corners = false", btop_after)
        # cava keeps user's [general] framerate/bar_width and [eq], only updates [color] theme
        cava_after = cava_conf.read_text(encoding="utf-8")
        self.assertIn("framerate = 120", cava_after)
        self.assertIn("bar_width = 4", cava_after)
        self.assertIn("theme = 'selandia-miku'", cava_after)
        self.assertIn("[eq]\n1 = 1", cava_after)

        # Simulate user manually changing btop graph_symbol after apply; restore must keep user edit
        btop_conf.write_text(btop_after.replace('graph_symbol = "braille"', 'graph_symbol = "block"'), encoding="utf-8")

        restored = terminal_theme.restore(
            config_home=self.config,
            home_dir=self.home,
            state_path=self.state,
            reload=False,
        )
        self.assertIn("btop/graph_symbol", restored["skipped"])
        self.assertEqual(alacritty_conf.read_text(encoding="utf-8"), orig_alacritty)
        btop_final = btop_conf.read_text(encoding="utf-8")
        self.assertIn('color_theme = "nord"', btop_final)
        self.assertIn("rounded_corners = true", btop_final)
        self.assertIn("update_ms = 500", btop_final)
        self.assertIn('graph_symbol = "block"', btop_final)
        self.assertNotIn("theme_background", btop_final)
        cava_final = cava_conf.read_text(encoding="utf-8")
        self.assertIn("theme = 'solarized_dark'", cava_final)
        self.assertIn("framerate = 120", cava_final)

    def test_fish_beats_frozen_theme_and_respects_user_config_fish(self):
        if not shutil.which("fish"):
            self.skipTest("fish not installed")
        conf_d = self.config / "fish/conf.d"
        conf_d.mkdir(parents=True)
        (conf_d / "fish_frozen_theme.fish").write_text(
            "set --global fish_color_command blue\n"
            "set --global fish_color_autosuggestion 555 brblack\n"
            "set --global fish_pager_color_selected_background -r\n",
            encoding="utf-8",
        )
        terminal_theme.apply(
            {"preset": "miku_blueprint", "color_mode": "dark"},
            config_home=self.config,
            home_dir=self.home,
            state_path=self.state,
            reload=False,
        )
        tokens = terminal_theme.palette_tokens({"preset": "miku_blueprint", "color_mode": "dark"})
        env = {**os.environ, "HOME": str(self.home), "XDG_CONFIG_HOME": str(self.config)}
        env.pop("SSH_TTY", None)
        env.pop("SSH_CONNECTION", None)

        proc = subprocess.run(
            ["fish", "-i", "-c", "printf '%s|%s|%s|%s\\n' \"$fish_color_command\" \"$fish_color_autosuggestion\" \"$fish_pager_color_selected_background\" \"$LS_COLORS\""],
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=5,
            start_new_session=True,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        parts = proc.stdout.strip().split("|")
        self.assertEqual(parts[0], "cyan")
        self.assertEqual(parts[1], "brblack")
        self.assertEqual(parts[2], f"--background={tokens['teal_wash'].lstrip('#')}")
        self.assertEqual(parts[3], terminal_theme.LS_COLORS_VALUE)

        # Prompt & right prompt render cleanly in a dirty git repo
        repo = self.tmp / "repo"
        repo.mkdir()
        subprocess.run(["git", "init", "-q", "-b", "main"], cwd=repo, check=True, timeout=5)
        (repo / "dirty.txt").write_text("x\n", encoding="utf-8")
        p_proc = subprocess.run(
            ["fish", "-i", "-c", "fish_greeting; false; fish_prompt; echo; set CMD_DURATION 3500; fish_right_prompt; echo; set CMD_DURATION 65200; fish_right_prompt; echo"],
            cwd=repo,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=5,
            start_new_session=True,
        )
        self.assertEqual(p_proc.returncode, 0, p_proc.stderr)
        plain = re.sub(r"\x1b\[[0-9;]*[A-Za-z]", "", p_proc.stdout)
        self.assertIn("Selandia Niri · ", plain)
        self.assertIn("main•", plain)
        self.assertIn("✕ 1", plain)
        self.assertIn("❯", plain)
        self.assertIn("3.5s", plain)
        self.assertIn("1m5.2s", plain)

        # Greeting stays silent over SSH
        ssh_env = {**env, "SSH_TTY": "/dev/pts/9"}
        ssh_proc = subprocess.run(
            ["fish", "-i", "-c", "fish_greeting"],
            env=ssh_env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=5,
            start_new_session=True,
        )
        self.assertEqual(ssh_proc.stdout, "")

        # User override in config.fish wins over conf.d
        (self.config / "fish/config.fish").write_text("set --global fish_color_command yellow\n", encoding="utf-8")
        ov = subprocess.run(
            ["fish", "-i", "-c", "echo $fish_color_command"],
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=5,
            start_new_session=True,
        )
        self.assertEqual(ov.stdout.strip(), "yellow")

    def test_bash_prompt_and_ls_colors_match_fish(self):
        if not shutil.which("bash"):
            self.skipTest("bash not installed")
        terminal_theme.apply(
            {"preset": "miku_blueprint", "color_mode": "dark"},
            config_home=self.config,
            home_dir=self.home,
            state_path=self.state,
            reload=False,
        )
        repo = self.tmp / "bash-repo"
        repo.mkdir()
        subprocess.run(["git", "init", "-q", "-b", "dev"], cwd=repo, check=True, timeout=5)
        (repo / "hello.txt").write_text("hi\n", encoding="utf-8")
        env = {**os.environ, "HOME": str(self.home), "XDG_CONFIG_HOME": str(self.config), "NO_FISH": "1"}
        env.pop("SSH_TTY", None)
        env.pop("SSH_CONNECTION", None)
        bashrc = self.home / ".bashrc"
        proc = subprocess.run(
            [
                "bash",
                "--norc",
                "--noprofile",
                "-i",
                "-c",
                f'source "{bashrc}"; (exit 7); __selandia_miku_prompt; printf "%s\\n%s\\n" "$LS_COLORS" "$PS1"',
            ],
            cwd=repo,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=5,
            start_new_session=True,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        lines = proc.stdout.splitlines()
        self.assertEqual(lines[0], terminal_theme.LS_COLORS_VALUE)
        self.assertIn("dev", lines[1])
        self.assertIn("✕ 7", lines[1])
        self.assertIn("❯", lines[1])

    def test_refuses_symlinks_for_config_and_state(self):
        target = self.tmp / "outside.txt"
        target.write_text("keep\n", encoding="utf-8")
        fish_dir = self.config / "fish/conf.d"
        fish_dir.mkdir(parents=True)
        (fish_dir / "90-selandia-miku.fish").symlink_to(target)
        with self.assertRaises(OSError):
            terminal_theme.apply(
                {"preset": "miku_blueprint"},
                config_home=self.config,
                home_dir=self.home,
                state_path=self.state,
                reload=False,
            )
        self.assertEqual(target.read_text(encoding="utf-8"), "keep\n")

    def test_isolated_config_home_without_home_dir_never_touches_live_bashrc(self):
        isolated = self.tmp / "standalone_cfg"
        isolated.mkdir()
        res = terminal_theme.apply(
            {"preset": "miku_blueprint"},
            config_home=isolated,
            state_path=self.state,
            reload=False,
        )
        self.assertIsNone(res["home_dir"])
        journal = json.loads(self.state.read_text(encoding="utf-8"))
        self.assertIsNone(journal["bashrc"])

    def test_live_hot_reload_markers_and_signals(self):
        from unittest.mock import patch
        parsed = tomllib.loads(appearance.render_files({"preset": "miku_blueprint"})["alacritty.toml"])
        self.assertTrue(parsed["general"]["live_config_reload"])
        fish_conf = terminal_theme.render_fish_conf({"preset": "miku_blueprint"})
        self.assertIn("function __selandia_miku_theme_watch --on-variable __selandia_miku_theme_gen", fish_conf)
        calls = []
        with patch.object(terminal_theme.subprocess, "run", side_effect=lambda cmd, **_kw: calls.append(cmd)), \
             patch.object(terminal_theme.shutil, "which", return_value="/usr/bin/fish"):
            warnings = terminal_theme._reload_live_terminals()
        self.assertEqual(warnings, [])
        uid = str(os.getuid())
        self.assertIn(["pkill", "-u", uid, "-USR2", "-x", "cava"], calls)
        self.assertIn(["pkill", "-u", uid, "-USR2", "-x", "btop"], calls)
        self.assertTrue(any(c[:2] == ["fish", "-c"] and "__selandia_miku_theme_gen" in c[2] for c in calls))

    def test_cli_status_and_invalid_args(self):
        self.assertEqual(terminal_theme.main(["--bogus"]), 2)
        env = {
            **os.environ,
            "HOME": str(self.home),
            "XDG_CONFIG_HOME": str(self.config),
            "XDG_STATE_HOME": str(self.tmp / "xdg_state"),
        }
        proc = subprocess.run(
            [sys.executable, str(ROOT / "niri/shell/terminal_theme.py"), "status"],
            env=env,
            capture_output=True,
            text=True,
            timeout=5,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertFalse(json.loads(proc.stdout)["managed"])


if __name__ == "__main__":
    unittest.main()
