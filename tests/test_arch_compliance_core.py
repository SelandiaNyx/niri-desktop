"""Arch Linux & PipeWire core compliance unit tests (Batch 2 audio core + Batch 3 Arch Wiki core)."""
from __future__ import annotations

import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import MagicMock, patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "niri/shell"))

import capability_registry
import config_files_backend as cfg_be
import frontend_state
import live_probe
import performance_backend
import polkit_helper
import security_backend
import software_deps
import system_audit
import system_tweaks_backend as tweaks


def _res(returncode: int = 0, stdout: str = "", stderr: str = ""):
    return type("Res", (), {"returncode": returncode, "stdout": stdout, "stderr": stderr})()


class TestUfwAndPolkitCompliance(unittest.TestCase):
    def test_ufw_conf_prevents_false_active_and_reports_docker_caveat(self):
        with tempfile.TemporaryDirectory(prefix="selandia-ufw-") as tmp:
            conf = Path(tmp) / "ufw.conf"
            conf.write_text("# comment\nENABLED=no\nLOGLEVEL=low\n", encoding="utf-8")
            self.assertFalse(security_backend.read_ufw_conf_enabled(conf))
            conf.write_text("# ENABLED=no\nENABLED=yes\n", encoding="utf-8")
            self.assertTrue(security_backend.read_ufw_conf_enabled(conf))

        def fake_run(cmd, **_kw):
            if cmd[:3] == ["systemctl", "is-active", "ufw.service"]:
                return _res(0, "active\n")
            if cmd[:3] == ["systemctl", "is-enabled", "ufw.service"]:
                return _res(0, "enabled\n")
            if cmd[:3] == ["systemctl", "is-active", "docker.service"]:
                return _res(0, "active\n")
            if cmd[:2] == ["ufw", "status"]:
                return _res(1, "", "ERROR: You need to be root to run this script")
            return _res(0, "")

        with patch.object(security_backend.shutil, "which", return_value="/usr/bin/fake"), \
             patch.object(security_backend.subprocess, "run", side_effect=fake_run), \
             patch.object(security_backend, "read_ufw_conf_enabled", return_value=False):
            st = security_backend.read_ufw(privileged=False)
            self.assertTrue(st["installed"])
            self.assertTrue(st["service_active"])
            self.assertFalse(st["conf_enabled"])
            self.assertFalse(st["active"], "ufw.service active + ENABLED=no MUST NOT report active!")
            self.assertTrue(st["docker_active"])
            self.assertIn("DOCKER-USER", st["docker_warning"])

        with patch.object(security_backend.shutil, "which", return_value="/usr/bin/fake"), \
             patch.object(security_backend.subprocess, "run", side_effect=fake_run), \
             patch.object(security_backend, "read_ufw_conf_enabled", return_value=True):
            st_on = security_backend.read_ufw(privileged=False)
            self.assertTrue(st_on["active"])
            self.assertTrue(st_on["docker_active"])
            self.assertIn("DOCKER-USER", st_on["docker_warning"])

    def test_ufw_privileged_read_single_prompt_and_set_ufw_persists_service(self):
        ufw_calls: list[list[str]] = []
        sys_calls: list[tuple[str, str, bool]] = []

        with patch.object(security_backend.shutil, "which", return_value="/usr/bin/fake"), \
             patch.object(security_backend.subprocess, "run", return_value=_res(0, "active\n")), \
             patch.object(security_backend, "read_ufw_conf_enabled", return_value=True), \
             patch.object(security_backend, "_read_ufw_default_policies", return_value=("deny", "allow")), \
             patch.object(polkit_helper, "ufw_command", side_effect=lambda a: (ufw_calls.append(list(a)), "Status: active\n[ 1] 22/tcp                     ALLOW IN    Anywhere\n")[1]):
            st = security_backend.read_ufw(privileged=True)
        self.assertEqual(ufw_calls, [["status", "numbered"]])
        self.assertEqual(st["default_in"], "deny")
        self.assertEqual(st["default_out"], "allow")
        self.assertEqual(len(st["rules"]), 1)

        ufw_calls.clear()
        with patch.object(polkit_helper, "ufw_command", side_effect=lambda a: (ufw_calls.append(list(a)), "Firewall is active")[1]), \
             patch.object(polkit_helper, "systemctl_system", side_effect=lambda act, u, now=False: (sys_calls.append((act, u, now)), "")[1]), \
             patch.object(security_backend, "_probe_docker_state", return_value=(True, True)):
            out_on = security_backend.set_ufw_enabled(True)
            out_off = security_backend.set_ufw_enabled(False)
        self.assertEqual(ufw_calls, [["enable"], ["disable"]])
        self.assertEqual(sys_calls, [
            ("enable", "ufw.service", True),
            ("disable", "ufw.service", True),
        ])
        self.assertIn("DOCKER-USER", out_on)
        self.assertTrue(out_off)

    def test_polkit_helper_allowlist_udev_daemon_reload_sysctl_paccache_and_mode(self):
        self.assertNotIn("cp", polkit_helper._ALLOWED_BINARIES)

        calls: list[list[str]] = []
        with patch.object(polkit_helper, "run_privileged", side_effect=lambda argv, **_kw: (calls.append(list(argv)), "ok")[1]):
            polkit_helper.reload_udev_pci()
            polkit_helper.daemon_reload()
            polkit_helper.apply_sysctl_file("/etc/sysctl.d/99-selandia-zram.conf")
            polkit_helper.apply_sysctl_file()

        self.assertEqual(calls[0], ["udevadm", "control", "--reload-rules"])
        self.assertEqual(calls[1], [
            "udevadm", "trigger", "--action=change", "--subsystem-match=pci", "--attr-match=vendor=0x8086",
        ])
        self.assertEqual(calls[2], ["systemctl", "daemon-reload"])
        self.assertEqual(calls[3], ["sysctl", "--system"])
        self.assertEqual(calls[4], ["sysctl", "--system"])

        with self.assertRaises(ValueError):
            polkit_helper.apply_sysctl_file("/etc/sysctl.d/99-evil.conf")

        # paccache runs both -rk2 and -ruk0; absent paccache raises instead of pacman -Sc
        calls.clear()
        with patch.object(polkit_helper.shutil, "which", return_value="/usr/bin/paccache"), \
             patch.object(polkit_helper, "run_privileged", side_effect=lambda argv, **_kw: (calls.append(list(argv)), "done")[1]):
            polkit_helper.clean_pacman_cache()
        self.assertEqual(calls, [["paccache", "-rk2"], ["paccache", "-ruk0"]])

        with patch.object(polkit_helper.shutil, "which", return_value=None):
            with self.assertRaises(RuntimeError):
                polkit_helper.clean_pacman_cache()

        # write_system_config preserves existing file mode and defaults to 0644 for new files
        with tempfile.TemporaryDirectory(prefix="selandia-mode-") as tmp:
            existing = Path(tmp) / "main.conf"
            existing.write_text("[General]\n", encoding="utf-8")
            existing.chmod(0o640)
            missing = Path(tmp) / "new.conf"
            allowed = frozenset({str(existing), str(missing)})
            calls.clear()
            with patch.object(polkit_helper, "_ALLOWED_SYSTEM_CONFIGS", allowed), \
                 patch.object(polkit_helper, "run_privileged", side_effect=lambda argv, **_kw: (calls.append(list(argv)), "")[1]):
                polkit_helper.write_system_config(str(existing), "[General]\nAutoEnable=true\n")
                polkit_helper.write_system_config(str(missing), "[General]\n")
            self.assertEqual(calls[0][:4], ["install", "-D", "-m", "0640"])
            self.assertEqual(calls[1][:4], ["install", "-D", "-m", "0644"])

    def test_tailscale_toggle_ensures_tailscaled_service_started_before_up(self):
        calls: list[list[str]] = []
        with patch.object(polkit_helper.shutil, "which", return_value="/usr/bin/systemctl"), \
             patch.object(polkit_helper.subprocess, "run", return_value=_res(3, "inactive\n")), \
             patch.object(polkit_helper, "run_privileged", side_effect=lambda argv, **_kw: (calls.append(list(argv)), "")[1]):
            polkit_helper.tailscale_toggle(True)
        self.assertEqual(calls, [
            ["systemctl", "enable", "--now", "--", "tailscaled.service"],
            ["tailscale", "up"],
        ])


class TestAudioCoreCompliance(unittest.TestCase):
    def test_pipewire_allowed_rates_quantum_scaling_pulse_dropin_and_no_clobber(self):
        with tempfile.TemporaryDirectory(prefix="selandia-pw-core-") as tmp:
            cfg = Path(tmp) / "cfg"
            st = Path(tmp) / "state"
            cmds: list[list[str]] = []
            with patch.dict(os.environ, {"XDG_CONFIG_HOME": str(cfg), "XDG_STATE_HOME": str(st)}), \
                 patch.object(tweaks.shutil, "which", return_value="/usr/bin/pw-metadata"), \
                 patch.object(tweaks.subprocess, "run", side_effect=lambda argv, **_kw: (cmds.append(list(argv)), _res(0))[1]):
                frontend_state.clear_cache()

                # 1. Changing sample rate to 96000 must NOT clobber clock.force-quantum
                ok, _ = tweaks.apply_pipewire_settings(samplerate="96000")
                self.assertTrue(ok)
                conf_txt = (cfg / "pipewire/pipewire.conf.d/90-selandia-audio.conf").read_text(encoding="utf-8")
                self.assertIn("default.clock.allowed-rates = [ 44100 48000 88200 96000 176400 192000 ]", conf_txt)
                self.assertIn("default.clock.min-quantum   = 128", conf_txt)
                self.assertIn("default.clock.max-quantum   = 4096", conf_txt)
                self.assertEqual(cmds, [["pw-metadata", "-n", "settings", "0", "clock.force-rate", "96000"]])

                # 2. Setting default 48000 keeps clock.force-rate at 0 for dynamic rate switching
                cmds.clear()
                ok2, _ = tweaks.apply_pipewire_settings(samplerate="48000")
                self.assertTrue(ok2)
                self.assertEqual(cmds, [["pw-metadata", "-n", "settings", "0", "clock.force-rate", "0"]])

                # 3. Setting quantum=128 creates pipewire-pulse drop-in and touches ONLY clock.force-quantum
                cmds.clear()
                ok3, _ = tweaks.apply_pipewire_settings(quantum="128")
                self.assertTrue(ok3)
                pulse_conf = cfg / "pipewire/pipewire-pulse.conf.d/90-selandia-pulse.conf"
                self.assertTrue(pulse_conf.is_file())
                ptxt = pulse_conf.read_text(encoding="utf-8")
                self.assertIn("pulse.min.req     = 128/48000", ptxt)
                self.assertIn("pulse.min.quantum = 128/48000", ptxt)
                self.assertEqual(cmds, [["pw-metadata", "-n", "settings", "0", "clock.force-quantum", "128"]])

                # 4. Raising quantum >= 256 removes pipewire-pulse drop-in
                cmds.clear()
                ok4, _ = tweaks.apply_pipewire_settings(quantum="512")
                self.assertTrue(ok4)
                self.assertFalse(pulse_conf.exists())

                # 5. 192 kHz scales min/max quantum safely to 256 / 8192
                ok5, _ = tweaks.apply_pipewire_settings(samplerate="192000", quantum="1024")
                self.assertTrue(ok5)
                conf_192 = (cfg / "pipewire/pipewire.conf.d/90-selandia-audio.conf").read_text(encoding="utf-8")
                self.assertIn("default.clock.min-quantum   = 256", conf_192)
                self.assertIn("default.clock.max-quantum   = 8192", conf_192)

            # 6. pw-metadata non-zero exit must surface error
            with patch.dict(os.environ, {"XDG_CONFIG_HOME": str(cfg), "XDG_STATE_HOME": str(st)}), \
                 patch.object(tweaks.shutil, "which", return_value="/usr/bin/pw-metadata"), \
                 patch.object(tweaks.subprocess, "run", return_value=_res(1, "", "pipewire socket error")):
                ok_fail, msg_fail = tweaks.apply_pipewire_settings(quantum="256")
                self.assertFalse(ok_fail)
                self.assertIn("pipewire socket error", msg_fail)

    def test_persist_pipewire_runtime_guards_transient_gaming_and_performance_overrides(self):
        for mode in ("gaming", "performance"):
            with self.subTest(mode=mode), \
                 patch.object(performance_backend, "read_state", return_value={"mode": mode, "gaming_low_latency_audio": True}), \
                 patch.object(tweaks, "apply_pipewire_settings") as m_apply:
                ok, _msg = tweaks.persist_pipewire_runtime()
                self.assertFalse(ok)
                m_apply.assert_not_called()

        with patch.object(performance_backend, "read_state", return_value={"mode": "balanced", "gaming_low_latency_audio": True}), \
             patch.object(live_probe, "probe_live_values", return_value={
                 "sound.pw_samplerate": live_probe.LiveValue("sound.pw_samplerate", "48000", None, "runtime", "pw", None, None, None),
                 "sound.pw_quantum": live_probe.LiveValue("sound.pw_quantum", "512", None, "runtime", "pw", None, None, None),
             }), \
             patch.object(tweaks, "apply_pipewire_settings", return_value=(True, "ok")) as m_apply:
            ok, _ = tweaks.persist_pipewire_runtime()
            self.assertTrue(ok)
            m_apply.assert_called_once_with(samplerate="48000", quantum="512")

    def test_capability_gaming_low_latency_audio_applies_in_both_gaming_and_performance(self):
        for mode in ("gaming", "performance"):
            with self.subTest(mode=mode), tempfile.TemporaryDirectory(prefix="selandia-ll-") as tmp:
                with patch.dict(os.environ, {"XDG_STATE_HOME": tmp}), \
                     patch.object(performance_backend, "set_auto_policy", return_value={"mode": mode}), \
                     patch.object(performance_backend, "_apply_pipewire_quantum") as m_pw, \
                     patch.object(tweaks, "notify_bar_prefs_changed", return_value=(True, "ok")):
                    frontend_state.clear_cache()
                    ok_off, _ = capability_registry.apply_value("perf.gaming_low_latency_audio", False, installed_pkgs={"pipewire"})
                    ok_on, _ = capability_registry.apply_value("perf.gaming_low_latency_audio", True, installed_pkgs={"pipewire"})
                self.assertTrue(ok_off and ok_on)
                self.assertEqual([c.args[0] for c in m_pw.call_args_list], ["balanced", mode])

    def test_easyeffects_service_mode_unit_and_user_scoped_probe(self):
        with tempfile.TemporaryDirectory(prefix="selandia-ee-") as tmp:
            cfg = Path(tmp) / "cfg"
            cmds: list[list[str]] = []

            def fake_run(argv, **_kw):
                cmds.append(list(argv))
                if argv[0] == "pgrep":
                    return _res(1)  # exited cleanly after -q
                return _res(0)

            with patch.dict(os.environ, {"XDG_CONFIG_HOME": str(cfg)}), \
                 patch.object(tweaks.shutil, "which", side_effect=lambda name: f"/usr/bin/{name}"), \
                 patch.object(tweaks.subprocess, "run", side_effect=fake_run):
                ok_en, _ = tweaks.set_easyeffects_enabled(True)
                self.assertTrue(ok_en)
                unit_p = cfg / "systemd/user/easyeffects.service"
                self.assertTrue(unit_p.is_file())
                unit_txt = unit_p.read_text(encoding="utf-8")
                self.assertIn("--service-mode", unit_txt)
                self.assertNotIn("--gapplication-service", unit_txt)
                self.assertIn(["systemctl", "--user", "daemon-reload"], cmds)
                self.assertIn(["systemctl", "--user", "enable", "--now", "easyeffects.service"], cmds)

                cmds.clear()
                ok_dis, _ = tweaks.set_easyeffects_enabled(False)
                self.assertTrue(ok_dis)
                self.assertIn(["systemctl", "--user", "disable", "--now", "easyeffects.service"], cmds)
                self.assertIn(["/usr/bin/easyeffects", "-q"], cmds)
                # Exited cleanly after -q -> pkill NOT invoked!
                self.assertFalse(any(c[0] == "pkill" for c in cmds))

                # Stuck process after -q -> falls back to user-scoped pkill -u <uid> -x easyeffects
                cmds.clear()
                pgrep_calls = [0]
                def fake_stuck(argv, **_kw):
                    cmds.append(list(argv))
                    if argv[0] == "pgrep":
                        pgrep_calls[0] += 1
                        return _res(0 if pgrep_calls[0] <= 2 else 1)
                    return _res(0)
                mono = [0.0]
                def fake_mono():
                    mono[0] += 1.5
                    return mono[0]
                with patch.object(tweaks.subprocess, "run", side_effect=fake_stuck), \
                     patch("time.monotonic", side_effect=fake_mono), \
                     patch("time.sleep", return_value=None):
                    ok_dis2, _ = tweaks.set_easyeffects_enabled(False)
                self.assertTrue(ok_dis2)
                self.assertIn(["pkill", "-u", str(os.getuid()), "-x", "easyeffects"], cmds)

            # Verify live_probe checks BOTH easyeffects.service and user-scoped pgrep -u <uid>
            probe_cmds: list[list[str]] = []
            with patch.dict(os.environ, {"XDG_CONFIG_HOME": str(cfg)}), \
                 patch.object(live_probe._ProbeContext, "user_units", return_value={
                     "easyeffects.service": {"Id": "easyeffects.service", "ActiveState": "inactive", "UnitFileState": "disabled"},
                 }), \
                 patch.object(live_probe._ProbeContext, "_run", side_effect=lambda argv, **_kw: (probe_cmds.append(list(argv)), _res(0))[1]):
                lv = live_probe.probe_live_value("sound.easyeffects_enabled", mirror=False)
            self.assertTrue(lv.value)
            self.assertFalse(lv.disk)
            self.assertEqual(lv.sync, live_probe.SYNC_RUNTIME)
            self.assertEqual(probe_cmds, [["pgrep", "-u", str(os.getuid()), "-x", "easyeffects"]])

    def test_config_files_pipewire_comments_reset_spa_json_and_proxy_daemon_reload(self):
        # 1. SPA-JSON validation rejects unbalanced braces/brackets and unterminated quotes
        self.assertFalse(cfg_be.validate_content("desk.pipewire", "context.properties = {\n  default.clock.rate = 48000\n")[0])
        self.assertFalse(cfg_be.validate_content("desk.pipewire", 'context.properties = {\n  x = "unterminated\n}\n')[0])
        self.assertTrue(cfg_be.validate_content("desk.pipewire", "# comment\ncontext.properties = {\n  default.clock.rate = 48000\n}\n")[0])

        # 2. _hot_reload_pipewire_conf ignores commented lines & resets force-* to 0 when absent
        with tempfile.TemporaryDirectory(prefix="selandia-pw-cfg-") as tmp:
            pw = Path(tmp) / "90-selandia-audio.conf"
            pw.write_text("# default.clock.rate = 96000\n# default.clock.quantum = 128\n", encoding="utf-8")
            cmds: list[list[str]] = []
            with patch.object(cfg_be.shutil, "which", return_value="/usr/bin/pw-metadata"), \
                 patch.object(cfg_be.subprocess, "run", side_effect=lambda argv, **_kw: (cmds.append(list(argv)), _res(0))[1]):
                ok, _ = cfg_be._hot_reload_pipewire_conf(pw)
            self.assertTrue(ok)
            self.assertEqual(cmds, [
                ["pw-metadata", "-n", "settings", "0", "clock.force-rate", "0"],
                ["pw-metadata", "-n", "settings", "0", "clock.force-quantum", "0"],
            ])

            # 3. _hot_reload_proxy_conf runs systemctl --user daemon-reload when clearing proxy
            empty_proxy = Path(tmp) / "95-selandia-proxy.conf"
            cmds.clear()
            with patch.object(cfg_be.shutil, "which", return_value="/usr/bin/systemctl"), \
                 patch.object(cfg_be.subprocess, "run", side_effect=lambda argv, **_kw: (cmds.append(list(argv)), _res(0))[1]):
                ok_px, _ = cfg_be._hot_reload_proxy_conf(empty_proxy)
            self.assertTrue(ok_px)
            self.assertIn(["systemctl", "--user", "daemon-reload"], cmds)
            self.assertLess(
                cmds.index(["systemctl", "--user", "daemon-reload"]),
                next(i for i, c in enumerate(cmds) if c[:3] == ["systemctl", "--user", "unset-environment"]),
            )


class TestArchWikiCoreCompliance(unittest.TestCase):
    def test_sunshine_and_libvirt_resolvers_and_snapper_cleanup_pairing(self):
        # Sunshine prefers app-dev.lizardbyte.app.Sunshine.service, falls back to sunshine.service
        self.assertEqual(
            live_probe.resolve_sunshine_unit({
                "app-dev.lizardbyte.app.Sunshine.service": {"LoadState": "loaded"},
                "sunshine.service": {"LoadState": "not-found"},
            }),
            "app-dev.lizardbyte.app.Sunshine.service",
        )
        self.assertEqual(
            live_probe.resolve_sunshine_unit({
                "app-dev.lizardbyte.app.Sunshine.service": {"LoadState": "not-found"},
                "sunshine.service": {"LoadState": "loaded"},
            }),
            "sunshine.service",
        )
        sun_calls: list[tuple[str, bool]] = []
        with tempfile.TemporaryDirectory(prefix="selandia-sun-") as tmp:
            with patch.dict(os.environ, {"XDG_STATE_HOME": tmp}), \
                 patch.object(live_probe, "resolve_sunshine_unit", return_value="app-dev.lizardbyte.app.Sunshine.service"), \
                 patch.object(tweaks, "set_user_service", side_effect=lambda u, en: (sun_calls.append((u, en)), (True, "ok"))[1]):
                frontend_state.clear_cache()
                ok_sun, _ = capability_registry.apply_value("remote.sunshine_enabled", True, installed_pkgs={"sunshine"})
        self.assertTrue(ok_sun)
        self.assertEqual(sun_calls, [("app-dev.lizardbyte.app.Sunshine.service", True)])

        # Libvirt prefers modular virtqemud.socket unless monolithic libvirtd.socket is active/only
        self.assertEqual(
            live_probe.resolve_libvirt_socket({
                "virtqemud.socket": {"LoadState": "loaded", "ActiveState": "inactive", "UnitFileState": "disabled"},
                "libvirtd.socket": {"LoadState": "loaded", "ActiveState": "inactive", "UnitFileState": "disabled"},
            }),
            "virtqemud.socket",
        )
        self.assertEqual(
            live_probe.resolve_libvirt_socket({
                "virtqemud.socket": {"LoadState": "loaded", "ActiveState": "inactive", "UnitFileState": "disabled"},
                "libvirtd.socket": {"LoadState": "loaded", "ActiveState": "active", "UnitFileState": "enabled"},
            }),
            "libvirtd.socket",
        )

        # Snapper timeline enabling ALSO enables snapper-cleanup.timer
        svc_calls: list[tuple[str, bool]] = []
        with tempfile.TemporaryDirectory(prefix="selandia-snap-") as tmp:
            with patch.dict(os.environ, {"XDG_STATE_HOME": tmp}), \
                 patch.object(tweaks, "set_system_service", side_effect=lambda u, en: (svc_calls.append((u, en)), (True, "ok"))[1]):
                frontend_state.clear_cache()
                ok, _ = capability_registry.apply_value("backup.snapper_timeline", True, installed_pkgs={"snapper"})
        self.assertTrue(ok)
        self.assertEqual(svc_calls, [("snapper-timeline.timer", True), ("snapper-cleanup.timer", True)])

        # Libvirt conflict guard refuses enabling virtqemud.socket while libvirtd.socket is active
        with tempfile.TemporaryDirectory(prefix="selandia-virt-") as tmp:
            with patch.dict(os.environ, {"XDG_STATE_HOME": tmp}), \
                 patch.object(live_probe, "resolve_libvirt_socket", return_value="virtqemud.socket"), \
                 patch("subprocess.run", return_value=_res(0, "active\n")), \
                 patch.object(tweaks, "set_system_service") as m_sys:
                frontend_state.clear_cache()
                ok_v, msg_v = capability_registry.apply_value("vm.libvirt_autostart", True, installed_pkgs={"libvirt"})
        self.assertFalse(ok_v)
        self.assertIn("libvirtd.socket", msg_v)
        m_sys.assert_not_called()

    def test_software_deps_sources_binaries_multilib_and_aur_syu(self):
        self.assertEqual(software_deps.find_category_duplicates(), {})
        by_pkg = {d.package: d for items in software_deps.SUBMENU_DEPS.values() for d in items}
        self.assertEqual(by_pkg["protonplus"].source, "aur")
        self.assertEqual(by_pkg["mihomo"].source, "aur")
        self.assertEqual(by_pkg["cava"].source, "repo")
        self.assertEqual(by_pkg["pipewire-pulse"].binary, "pipewire-pulse")
        self.assertEqual(by_pkg["fcitx5-configtool"].binary, "fcitx5-config-qt")
        self.assertIn("pipewire-alsa", {d.package for d in software_deps.SUBMENU_DEPS["sound"]})
        self.assertIn("lib32-pipewire", {d.package for d in software_deps.SUBMENU_DEPS["gaming"]})
        self.assertIn("dnsmasq", {d.package for d in software_deps.SUBMENU_DEPS["network"]})
        self.assertIn("dnsmasq", {d.package for d in software_deps.SUBMENU_DEPS["virtualization"]})
        self.assertIn("podman", {d.package for d in software_deps.SUBMENU_DEPS["packages"]})

        # AUR-only installs MUST use paru -Syu --needed (never bare -S)
        with patch.object(software_deps.shutil, "which", side_effect=lambda name: f"/usr/bin/{name}" if name == "paru" else None):
            preview = software_deps.build_install_command_preview([], ["protonplus"])
            argv = software_deps.run_terminal_install([], ["protonplus"])
        self.assertIn("paru -Syu --needed -- protonplus", preview)
        self.assertIn("paru -Syu --needed -- protonplus", " ".join(argv))

        # Multilib check blocks steam/lib32-* installs when [multilib] is disabled
        with patch.object(software_deps, "multilib_enabled", return_value=False):
            with self.assertRaises(RuntimeError):
                software_deps.run_terminal_install(["steam", "lib32-pipewire"], [])

    def test_nm_ipv6_dns_proxy_empty_socks_cursor_index_theme_and_scx_guards(self):
        # 1. NM DNS sets IPv4 + IPv6 DNS & ignore-auto-dns
        nm_cmds: list[list[str]] = []
        def fake_nm(cmd, **_kw):
            nm_cmds.append(list(cmd))
            if cmd[:3] == ["nmcli", "-t", "-f"]:
                return _res(0, "uuid-1:802-3-ethernet:enp5s0\n")
            return _res(0)
        with patch.object(tweaks.shutil, "which", return_value="/usr/bin/nmcli"), \
             patch.object(tweaks.subprocess, "run", side_effect=fake_nm):
            ok, _ = tweaks.apply_nm_policy(dns_preset="cloudflare")
        self.assertTrue(ok)
        mod_cmd = next(c for c in nm_cmds if c[:3] == ["nmcli", "connection", "modify"])
        self.assertIn("ipv6.dns", mod_cmd)
        self.assertIn("2606:4700:4700::1111 2606:4700:4700::1001", mod_cmd)
        self.assertIn("ipv6.ignore-auto-dns", mod_cmd)

        parsed_nm = live_probe.parse_nmcli_connection("no\n\nno\nauto\n2606:4700:4700::1111\nyes\n")
        self.assertEqual(parsed_nm["dns_preset"], "cloudflare")

        # 2. Proxy empty socks_addr never writes invalid all_proxy=socks5h:// and direct calls daemon-reload
        with tempfile.TemporaryDirectory(prefix="selandia-px-") as tmp:
            cfg = Path(tmp) / "cfg"
            st = Path(tmp) / "state"
            px_cmds: list[list[str]] = []
            with patch.dict(os.environ, {"XDG_CONFIG_HOME": str(cfg), "XDG_STATE_HOME": str(st)}), \
                 patch.object(tweaks.shutil, "which", return_value="/usr/bin/fake"), \
                 patch.object(tweaks.subprocess, "run", side_effect=lambda argv, **_kw: (px_cmds.append(list(argv)), _res(0))[1]):
                frontend_state.clear_cache()
                frontend_state.set_value("net.proxy_mode", "manual")
                frontend_state.set_value("net.proxy_http", "127.0.0.1:7897")
                frontend_state.set_value("net.proxy_socks", "")
                ok_m, _ = tweaks.apply_proxy_settings()
                self.assertTrue(ok_m)
                txt = (cfg / "environment.d/95-selandia-proxy.conf").read_text(encoding="utf-8")
                self.assertNotIn("socks5h://", txt)
                self.assertNotIn("all_proxy=", txt)

                px_cmds.clear()
                frontend_state.set_value("net.proxy_mode", "direct")
                ok_d, _ = tweaks.apply_proxy_settings()
                self.assertTrue(ok_d)
                self.assertIn(["systemctl", "--user", "daemon-reload"], px_cmds)

        # 3. Cursor sync writes ~/.icons/default/index.theme
        with tempfile.TemporaryDirectory(prefix="selandia-cur-") as tmp:
            home = Path(tmp) / "home"
            cfg = home / ".config"
            home.mkdir()
            with patch.dict(os.environ, {"HOME": str(home), "XDG_CONFIG_HOME": str(cfg)}), \
                 patch.object(tweaks.shutil, "which", return_value=None), \
                 patch.object(tweaks, "_validate_and_reload_niri", return_value=(True, "ok")):
                ok_c, _ = tweaks.set_icon_or_cursor_theme(cursor_theme="Bibata-Modern-Classic")
            self.assertTrue(ok_c)
            idx = home / ".icons/default/index.theme"
            self.assertTrue(idx.is_file())
            self.assertIn("[Icon Theme]", idx.read_text(encoding="utf-8"))
            self.assertIn("Inherits=Bibata-Modern-Classic", idx.read_text(encoding="utf-8"))

        # 4. scx_layered excluded unless configured; scx_loader.service conflict blocks scx.service
        with tempfile.TemporaryDirectory(prefix="selandia-scx-") as tmp:
            bdir = Path(tmp) / "bin"
            bdir.mkdir()
            for nm in ("scx_lavd", "scx_layered", "scx_loader"):
                p = bdir / nm
                p.write_text("#!/bin/sh\n", encoding="utf-8")
                p.chmod(0o755)
            fake_default = Path(tmp) / "scx_default"
            fake_default.write_text("SCX_SCHEDULER=scx_lavd\n", encoding="utf-8")
            self.assertEqual(live_probe.installed_scx_names(bdir, scx_default_path=fake_default), ["scx_lavd"])
            fake_default.write_text("SCX_SCHEDULER=scx_layered\nSCX_FLAGS='f:/etc/scx_layered.json'\n", encoding="utf-8")
            self.assertEqual(live_probe.installed_scx_names(bdir, scx_default_path=fake_default), ["scx_lavd", "scx_layered"])

        with patch.object(live_probe, "installed_scx_names", return_value=["scx_lavd"]), \
             patch.object(tweaks.shutil, "which", return_value="/usr/bin/fake"), \
             patch.object(tweaks.subprocess, "run", return_value=_res(0, "active\n")), \
             patch.object(polkit_helper, "systemctl_system") as m_sys:
            ok_scx, msg_scx = tweaks.set_scx_scheduler("scx_lavd")
        self.assertFalse(ok_scx)
        self.assertIn("scx_loader.service", msg_scx)
        m_sys.assert_not_called()

    def test_sysctl_ignores_deprecated_etc_sysctl_conf_and_earlyoom_uses_wall_clock(self):
        with tempfile.TemporaryDirectory(prefix="selandia-sys-") as tmp:
            root = Path(tmp)
            etc_d = root / "sysctl.d"
            etc_d.mkdir()
            (etc_d / "99-selandia-zram.conf").write_text("vm.swappiness = 180\n", encoding="utf-8")
            # Default etc_sysctl_conf is None -> never overridden by deprecated /etc/sysctl.conf
            val, path, _ = live_probe.sysctl_effective("vm.swappiness", dirs=(etc_d,))
            self.assertEqual(val, "180")
            self.assertEqual(path, str(etc_d / "99-selandia-zram.conf"))

            # EarlyOOM restart-pending check uses wall-clock ExecMainStartTimestamp (@epoch) / USec
            eo = root / "earlyoom"
            eo.write_text("EARLYOOM_ARGS='-m 5'\n", encoding="utf-8")
            mtime = eo.stat().st_mtime
            info_fresh = {
                "Id": "earlyoom.service", "ActiveState": "active", "UnitFileState": "enabled",
                "ExecMainStartTimestamp": f"@{int(mtime) + 60}",
                # Stale monotonic value (as after suspend) must be completely ignored!
                "ExecMainStartTimestampMonotonic": "1000",
            }
            lv_ok = live_probe._probe_unit("perf.earlyoom_enabled", "earlyoom.service", info_fresh, scope="system", cfg_path=eo)
            self.assertEqual(lv_ok.sync, live_probe.SYNC_LIVE)

            info_stale = {
                "Id": "earlyoom.service", "ActiveState": "active", "UnitFileState": "enabled",
                "ExecMainStartTimestampUSec": str(int((mtime - 120) * 1_000_000)),
            }
            lv_drift = live_probe._probe_unit("perf.earlyoom_enabled", "earlyoom.service", info_stale, scope="system", cfg_path=eo)
            self.assertEqual(lv_drift.sync, live_probe.SYNC_DRIFT)
            self.assertIn("restart pending", lv_drift.detail)

    def test_system_audit_xe_regex_zram_btrfs_trim_snapper_ufw_and_audio(self):
        with tempfile.TemporaryDirectory(prefix="selandia-audit-") as tmp:
            root = Path(tmp)
            mp = root / "modprobe.d"
            mp.mkdir()
            cmd = root / "cmdline"
            cmd.write_text("root=UUID=123 rw\n", encoding="utf-8")
            # Commented enable_psr=0 MUST NOT match!
            (mp / "xe.conf").write_text("# options xe enable_psr=0\n", encoding="utf-8")
            self.assertFalse(system_audit._has_active_xe_psr_guard(modprobe_dir=mp, cmdline_path=cmd))
            # Active options xe enable_psr=0 matches
            (mp / "xe.conf").write_text("# header\noptions xe enable_psr=0\n", encoding="utf-8")
            self.assertTrue(system_audit._has_active_xe_psr_guard(modprobe_dir=mp, cmdline_path=cmd))

            # Btrfs discard=async parser
            mounts = root / "mounts"
            mounts.write_text(
                "/dev/nvme0n1p3 / btrfs rw,noatime,ssd,discard=async,subvol=/@ 0 0\n"
                "/dev/nvme0n1p3 /home btrfs rw,noatime,ssd,discard=async,subvol=/@home 0 0\n",
                encoding="utf-8",
            )
            self.assertTrue(system_audit._has_btrfs_async_discard(mounts))

        # Full run_audit() verification with controlled probes
        def fake_active(unit: str, *, user: bool = False) -> bool:
            if user:
                return unit in (
                    "selandia-niri@waybar.service", "swaync.service",
                    "selandia-niri@polkit.service", "selandia-niri@clipboard-text.service",
                    "pipewire.service", "wireplumber.service", "pipewire-pulse.service",
                )
            return unit == "ufw.service"

        def fake_enabled(unit: str, *, user: bool = False) -> bool:
            if unit == "fstrim.timer":
                return False
            if unit == "snapper-timeline.timer":
                return True
            if unit == "snapper-cleanup.timer":
                return False
            return False

        with patch.object(system_audit, "_unit_active", side_effect=fake_active), \
             patch.object(system_audit, "_unit_enabled", side_effect=fake_enabled), \
             patch.object(system_audit, "_has_btrfs_async_discard", return_value=True), \
             patch.object(system_audit, "_read_zswap_disabled", return_value=False), \
             patch.object(system_audit, "_read_zram_sysctls", return_value={
                 "vm.swappiness": 180, "vm.watermark_boost_factor": 0,
                 "vm.watermark_scale_factor": 125, "vm.page-cluster": 0,
             }), \
             patch.object(security_backend, "read_ufw_conf_enabled", return_value=False):
            report = system_audit.run_audit()

        by_title = {c["title"]: c for c in report["checks"]}
        # ZRAM warns when zswap is enabled (not N)
        zram_check = next(c for c in report["checks"] if "ZRAM" in c["title"])
        self.assertEqual(zram_check["status"], "warn")
        # SSD TRIM is OK when Btrfs discard=async is active and fstrim.timer is disabled
        trim_check = next(c for c in report["checks"] if "TRIM" in c["title"])
        self.assertEqual(trim_check["status"], "ok")
        # Snapper warns when timeline enabled without cleanup
        snap_check = next(c for c in report["checks"] if "Snapper" in c["title"])
        self.assertEqual(snap_check["status"], "warn")
        # UFW warns when ufw.service active but ENABLED=no
        ufw_check = next(c for c in report["checks"] if "UFW" in c["title"])
        self.assertEqual(ufw_check["status"], "warn")
        # Layer 7 includes PipeWire & WirePlumber health check = ok AND accepts swaync.service!
        pw_check = next(c for c in report["checks"] if "PipeWire" in c["title"])
        self.assertEqual(pw_check["status"], "ok")
        daemon_check = next(c for c in report["checks"] if "Selandia" in c["title"])
        self.assertEqual(daemon_check["status"], "ok")
        _ = by_title

    def test_capability_registry_preserves_exact_64_keys_contract(self):
        self.assertEqual(len(capability_registry.CAPABILITIES), 64)
        self.assertEqual(set(capability_registry.CAPABILITIES), set(capability_registry.BINDINGS))
        self.assertEqual(set(capability_registry.CAPABILITIES), set(frontend_state.DEFAULTS))


if __name__ == "__main__":
    unittest.main()
