"""Unit tests for live_probe, sysctl precedence, scx/PipeWire/systemd/NM parsers & write-through."""
from __future__ import annotations

import os
from pathlib import Path
import stat
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "niri/shell"))

import capability_registry
import config_files_backend as cfg_be
import frontend_state
import live_probe
import polkit_helper
import system_tweaks_backend as tweaks


class LiveProbeUnitTests(unittest.TestCase):
    def test_sysctl_precedence_lexical_and_directory_override(self):
        with tempfile.TemporaryDirectory(prefix="selandia-sysctl-") as tmp:
            root = Path(tmp)
            etc_d = root / "etc_sysctl_d"
            usr_d = root / "usr_sysctl_d"
            etc_d.mkdir()
            usr_d.mkdir()

            # Earlier lexical file sets 60; later lexical file 99-z-zram.conf sets 180 -> 180 MUST win.
            (etc_d / "99-a-tuning.conf").write_text("# comment\nvm.swappiness = 60\n", encoding="utf-8")
            (etc_d / "99-z-zram.conf").write_text("# zram\n# line2\nvm.swappiness = 180\n", encoding="utf-8")
            # Same basename in lower-priority /usr/lib/sysctl.d must be ignored when /etc/sysctl.d has it.
            (usr_d / "99-z-zram.conf").write_text("vm.swappiness = 10\n", encoding="utf-8")

            val, path, line = live_probe.sysctl_effective(
                "vm.swappiness", dirs=(etc_d, usr_d), etc_sysctl_conf=root / "nonexistent.conf",
            )
            self.assertEqual(val, "180")
            self.assertEqual(path, str(etc_d / "99-z-zram.conf"))
            self.assertEqual(line, 3)

            # /dev/null symlink in higher-priority dir masks lower-priority file of same basename.
            (usr_d / "99-zz-masked.conf").write_text("vm.swappiness = 5\n", encoding="utf-8")
            os.symlink("/dev/null", etc_d / "99-zz-masked.conf")
            val2, path2, _ = live_probe.sysctl_effective(
                "vm.swappiness", dirs=(etc_d, usr_d), etc_sysctl_conf=root / "nonexistent.conf",
            )
            self.assertEqual(val2, "180")
            self.assertEqual(path2, str(etc_d / "99-z-zram.conf"))

    def test_scx_ops_parsing_and_dynamic_binary_discovery(self):
        known = ["scx_bpfland", "scx_cosmos", "scx_lavd", "scx_p2dq", "scx_rusty"]
        self.assertEqual(
            live_probe.parse_scx_ops("cosmos_1.1.8_x86_64_unknown_linux_gnu", known),
            "scx_cosmos",
        )
        self.assertEqual(live_probe.parse_scx_ops("lavd_1.0.8_gabcdef", known), "scx_lavd")
        self.assertEqual(live_probe.parse_scx_ops("scx_rusty_1.2", known), "scx_rusty")
        self.assertEqual(live_probe.parse_scx_ops("p2dq_0.4", known), "scx_p2dq")
        self.assertEqual(live_probe.parse_scx_ops("", known), "disabled")

        with tempfile.TemporaryDirectory(prefix="selandia-scx-bin-") as tmp:
            bdir = Path(tmp)
            for name in ("scx_cosmos", "scx_lavd", "scx_loader", "not_scx"):
                p = bdir / name
                p.write_text("#!/bin/sh\n", encoding="utf-8")
                p.chmod(0o755)
            # Non-executable scx_ file must be excluded
            nonexec = bdir / "scx_readme"
            nonexec.write_text("doc\n", encoding="utf-8")
            nonexec.chmod(0o644)

            names = live_probe.installed_scx_names(bdir)
            self.assertEqual(names, ["scx_cosmos", "scx_lavd"])
            choices = live_probe.installed_scx_schedulers(bdir)
            ids = [c[0] for c in choices]
            self.assertEqual(ids, ["disabled", "scx_cosmos", "scx_lavd"])

    def test_pw_metadata_and_pipewire_conf_parsing(self):
        sample = (
            'Found "settings" metadata 31\n'
            "update: id:0 key:'clock.rate' value:'48000' type:''\n"
            "update: id:0 key:'clock.quantum' value:'1024' type:''\n"
            "update: id:0 key:'clock.force-quantum' value:'256' type:''\n"
            "update: id:0 key:'clock.force-rate' value:'0' type:''\n"
        )
        meta = live_probe.parse_pw_metadata(sample)
        self.assertEqual(meta["clock.rate"], "48000")
        self.assertEqual(meta["clock.quantum"], "1024")
        self.assertEqual(meta["clock.force-quantum"], "256")
        self.assertEqual(meta["clock.force-rate"], "0")

        conf_text = (
            "context.properties = {\n"
            "    default.clock.rate          = 96000\n"
            "    default.clock.quantum       = 256\n"
            "}\n"
        )
        parsed = live_probe.parse_pipewire_conf(conf_text)
        self.assertEqual(parsed["default.clock.rate"], ("96000", 2))
        self.assertEqual(parsed["default.clock.quantum"], ("256", 3))

        # When drop-in is absent & force-quantum is 256 -> value='256', sync='runtime'
        with tempfile.TemporaryDirectory(prefix="selandia-pw-") as tmp:
            with patch.dict(os.environ, {"XDG_CONFIG_HOME": tmp}, clear=False), \
                 patch.object(live_probe._ProbeContext, "pw_metadata", return_value=(True, meta)):
                lv = live_probe.probe_live_value("sound.pw_quantum", mirror=False)
                self.assertEqual(lv.value, "256")
                self.assertIsNone(lv.disk)
                self.assertEqual(lv.sync, live_probe.SYNC_RUNTIME)
                self.assertEqual(lv.config_id, "desk.pipewire")

            # Regression: perf.gaming_low_latency_audio is a Gaming policy flag and must reflect
            # saved policy even when currently outside Gaming mode (clock.force-quantum == '0').
            idle_meta = {"clock.force-quantum": "0"}
            with patch.object(live_probe._ProbeContext, "pw_metadata", return_value=(True, idle_meta)), \
                 patch.object(live_probe._ProbeContext, "perf_state", return_value={"mode": "eco", "gaming_low_latency_audio": True}):
                lv_pol = live_probe.probe_live_value("perf.gaming_low_latency_audio", mirror=False)
                self.assertTrue(lv_pol.value)
                self.assertTrue(lv_pol.disk)
                self.assertEqual(lv_pol.sync, live_probe.SYNC_LIVE)
                self.assertIn("clock.force-quantum=0", lv_pol.detail)

    def test_systemctl_batch_and_nmcli_parsing(self):
        sc_out = (
            "Id=earlyoom.service\n"
            "ActiveState=active\n"
            "UnitFileState=enabled\n"
            "ExecMainStartTimestampMonotonic=5000000\n\n"
            "Id=sshd.service\n"
            "ActiveState=active\n"
            "UnitFileState=disabled\n"
        )
        parsed = live_probe.parse_systemctl_show(sc_out)
        self.assertEqual(parsed["earlyoom.service"]["ActiveState"], "active")
        self.assertEqual(parsed["sshd.service"]["UnitFileState"], "disabled")

        lv_drift = live_probe._probe_unit("remote.sshd_enabled", "sshd.service", parsed["sshd.service"], scope="system")
        self.assertTrue(lv_drift.value)
        self.assertFalse(lv_drift.disk)
        self.assertEqual(lv_drift.sync, live_probe.SYNC_DRIFT)

        nm = live_probe.parse_nmcli_connection("yes\n1.1.1.1 1.0.0.1\nyes\ndisabled\n")
        self.assertTrue(nm["metered"])
        self.assertEqual(nm["dns_preset"], "cloudflare")
        self.assertEqual(nm["ipv6_mode"], "disabled")

        nm_auto = live_probe.parse_nmcli_connection("unknown\n\nno\nauto\n")
        self.assertFalse(nm_auto["metered"])
        self.assertEqual(nm_auto["dns_preset"], "auto")
        self.assertEqual(nm_auto["ipv6_mode"], "auto")

    def test_capability_bindings_complete_and_mirror_throttled(self):
        self.assertEqual(set(capability_registry.BINDINGS), set(capability_registry.CAPABILITIES))
        self.assertEqual(len(capability_registry.CAPABILITIES), 64)
        self.assertEqual(capability_registry.BINDINGS["perf.swappiness"], "sys.sysctl_zram")
        self.assertEqual(capability_registry.BINDINGS["perf.scx_scheduler"], "sys.scx")
        self.assertEqual(capability_registry.BINDINGS["sound.pw_quantum"], "desk.pipewire")

        with tempfile.TemporaryDirectory(prefix="selandia-mirror-") as tmp:
            with patch.dict(os.environ, {"XDG_STATE_HOME": tmp}, clear=False):
                frontend_state.clear_cache()
                frontend_state.set_value("perf.swappiness", 60)
                frontend_state.clear_cache()
                # First mirror writes updated value immediately (60 -> 180)
                frontend_state.mirror("perf.swappiness", 180)
                frontend_state.flush_mirror()
                frontend_state.clear_cache()
                self.assertEqual(frontend_state.get("perf.swappiness"), 180)

    def test_polkit_write_single_prompt_and_swappiness_write_through(self):
        self.assertIn("/etc/sysctl.d/99-selandia-zram.conf", polkit_helper._ALLOWED_SYSTEM_CONFIGS)
        self.assertIn("/etc/default/scx", polkit_helper._ALLOWED_SYSTEM_CONFIGS)

        invoked: list[list[str]] = []
        with patch.object(polkit_helper, "run_privileged", side_effect=lambda argv, **_kw: invoked.append(list(argv)) or ""):
            polkit_helper.write_system_config("/etc/default/scx", "SCX_SCHEDULER=scx_cosmos\n")
        # Must incur strictly 1 pkexec call (install only, zero redundant cp -a)
        self.assertEqual(len(invoked), 1)
        self.assertEqual(invoked[0][0], "install")
        self.assertEqual(invoked[0][-1], "/etc/default/scx")

        # Swappiness write-through MUST target sys.sysctl_zram when 99-selandia-zram.conf wins precedence
        saved_calls: list[tuple[str, str]] = []
        sysctl_calls: list[tuple[str, int]] = []
        with patch.object(live_probe, "sysctl_effective",
                          return_value=("180", "/etc/sysctl.d/99-selandia-zram.conf", 3)), \
             patch.object(cfg_be, "save_config",
                          side_effect=lambda sid, txt, **_kw: saved_calls.append((sid, txt)) or {"ok": True}), \
             patch.object(polkit_helper, "set_sysctl",
                          side_effect=lambda k, v: sysctl_calls.append((k, v)) or ""):
            ok, _msg = tweaks.set_swappiness(140, persist=True)
            self.assertTrue(ok)
        self.assertEqual(len(saved_calls), 1)
        self.assertEqual(saved_calls[0][0], "sys.sysctl_zram")
        self.assertIn("vm.swappiness = 140", saved_calls[0][1])
        self.assertEqual(sysctl_calls, [("vm.swappiness", 140)])

    def test_set_scx_scheduler_writes_config_preserving_flags(self):
        saved: list[tuple[str, str]] = []
        sys_cmds: list[tuple[str, str]] = []
        orig_scx = "# comment\nSCX_SCHEDULER=scx_lavd\nSCX_FLAGS='-s 700'\n"
        with tempfile.TemporaryDirectory(prefix="selandia-scx-") as tmp:
            fake_scx = Path(tmp) / "scx"
            fake_scx.write_text(orig_scx, encoding="utf-8")
            with patch.object(live_probe, "installed_scx_names", return_value=["scx_cosmos", "scx_lavd"]), \
                 patch.object(tweaks.shutil, "which", return_value="/usr/bin/scx_cosmos"), \
                 patch.object(cfg_be, "save_config",
                              side_effect=lambda sid, txt, **_kw: saved.append((sid, txt)) or {"ok": True}), \
                 patch.object(polkit_helper, "systemctl_system",
                              side_effect=lambda act, unit, **_kw: sys_cmds.append((act, unit)) or ""), \
                 patch.object(tweaks, "_wait_scx_convergence", return_value=(True, "cosmos_1.1.8")), \
                 patch.object(tweaks, "Path", side_effect=lambda p: fake_scx if str(p) == "/etc/default/scx" else Path(p)):
                ok, _msg = tweaks.set_scx_scheduler("scx_cosmos")
                self.assertTrue(ok)
        self.assertEqual(saved[0][0], "sys.scx")
        self.assertIn("SCX_SCHEDULER=scx_cosmos", saved[0][1])
        self.assertIn("SCX_FLAGS='-s 700'", saved[0][1])
        self.assertTrue(any(unit == "scx.service" for _act, unit in sys_cmds))

    def test_scx_convergence_waits_for_delayed_bpf_load_and_skips_redundant_write(self):
        with tempfile.TemporaryDirectory(prefix="selandia-scx-wait-") as tmp:
            sysfs = Path(tmp) / "sched_ext"
            (sysfs / "root").mkdir(parents=True)
            state_p = sysfs / "state"
            ops_p = sysfs / "root/ops"
            state_p.write_text("disabled\n", encoding="utf-8")
            ops_p.write_text("", encoding="utf-8")

            polls = [0]
            def fake_sleep(_dt):
                polls[0] += 1
                if polls[0] >= 2:
                    state_p.write_text("enabled\n", encoding="utf-8")
                    ops_p.write_text("lavd_1.1.5_x86_64_unknown_linux_gnu\n", encoding="utf-8")

            with patch("time.sleep", side_effect=fake_sleep):
                ok, ops = tweaks._wait_scx_convergence(
                    "scx_lavd",
                    installed={"scx_lavd", "scx_cosmos"},
                    timeout=2.0,
                    interval=0.05,
                    sysfs_root=sysfs,
                )
            self.assertTrue(ok)
            self.assertIn("lavd_1.1.5", ops)

            # When /etc/default/scx already contains SCX_SCHEDULER=scx_lavd, skip duplicate save_config pkexec call.
            fake_scx = Path(tmp) / "scx"
            fake_scx.write_text("SCX_SCHEDULER=scx_lavd\n", encoding="utf-8")
            saved_calls: list[str] = []
            with patch.object(live_probe, "installed_scx_names", return_value=["scx_lavd"]), \
                 patch.object(tweaks.shutil, "which", return_value="/usr/bin/scx_lavd"), \
                 patch.object(cfg_be, "save_config", side_effect=lambda sid, *_a, **_kw: saved_calls.append(sid)), \
                 patch.object(polkit_helper, "systemctl_system", return_value=""), \
                 patch.object(tweaks, "_wait_scx_convergence", return_value=(True, "lavd_1.1.5")), \
                 patch.object(tweaks, "Path", side_effect=lambda p: fake_scx if str(p) == "/etc/default/scx" else Path(p)):
                ok2, _msg2 = tweaks.set_scx_scheduler("scx_lavd")
            self.assertTrue(ok2)
            self.assertEqual(saved_calls, [])

    def test_config_hot_reload_handlers_and_nm_reapply(self):
        with tempfile.TemporaryDirectory(prefix="selandia-hotcfg-") as tmp:
            cfg = Path(tmp)
            pw = cfg / "pipewire/pipewire.conf.d/90-selandia-audio.conf"
            pw.parent.mkdir(parents=True)
            pw.write_text("context.properties = {\n    default.clock.rate = 96000\n    default.clock.quantum = 256\n}\n")
            proxy = cfg / "environment.d/95-selandia-proxy.conf"
            proxy.parent.mkdir(parents=True)
            proxy.write_text("http_proxy=http://127.0.0.1:7897\nno_proxy=localhost\n")
            cmds: list[list[str]] = []
            ok_res = type("R", (), {"returncode": 0, "stdout": "", "stderr": ""})()
            with patch.dict(os.environ, {"XDG_CONFIG_HOME": str(cfg)}), \
                 patch.object(cfg_be.shutil, "which", return_value="/usr/bin/tool"), \
                 patch.object(cfg_be.subprocess, "run", side_effect=lambda cmd, **_kw: (cmds.append(cmd), ok_res)[1]):
                ok_pw, _ = cfg_be.reload_config("desk.pipewire")
                ok_px, _ = cfg_be.reload_config("desk.proxy")
            self.assertTrue(ok_pw)
            self.assertTrue(ok_px)
            self.assertIn(["pw-metadata", "-n", "settings", "0", "clock.force-rate", "96000"], cmds)
            self.assertIn(["pw-metadata", "-n", "settings", "0", "clock.force-quantum", "256"], cmds)
            self.assertTrue(any(c[:3] == ["systemctl", "--user", "set-environment"] and "http_proxy=http://127.0.0.1:7897" in c for c in cmds))

            with patch.object(polkit_helper, "apply_sysctl_file", return_value="") as m_sys, \
                 patch.object(polkit_helper, "reload_udev_pci", return_value="") as m_udev:
                self.assertTrue(cfg_be.reload_config("sys.sysctl_zram")[0])
                self.assertTrue(cfg_be.reload_config("sys.udev_arc")[0])
            m_sys.assert_called_once_with("/etc/sysctl.d/99-selandia-zram.conf")
            m_udev.assert_called_once()

            # NetworkManager policy should prefer zero-drop `nmcli device reapply` before `connection up`.
            nm_cmds: list[list[str]] = []
            def fake_nm(cmd, **_kw):
                nm_cmds.append(cmd)
                if cmd[:3] == ["nmcli", "-t", "-f"]:
                    return type("R", (), {"returncode": 0, "stdout": "uuid-1:802-3-ethernet:enp5s0\n", "stderr": ""})()
                return ok_res
            with patch.object(tweaks.shutil, "which", return_value="/usr/bin/nmcli"), \
                 patch.object(tweaks.subprocess, "run", side_effect=fake_nm):
                ok_nm, _ = tweaks.apply_nm_policy(dns_preset="cloudflare")
            self.assertTrue(ok_nm)
            self.assertIn(["nmcli", "device", "reapply", "enp5s0"], nm_cmds)
            self.assertFalse(any(c[:3] == ["nmcli", "connection", "up"] for c in nm_cmds))

    def test_notif_focus_mode_maps_gaming_auto_dnd_to_live_gaming(self):
        fake_dnd_on = type("Res", (), {"returncode": 0, "stdout": "true", "stderr": ""})()
        with tempfile.TemporaryDirectory(prefix="selandia-notif-") as tmp:
            with patch.dict(os.environ, {"XDG_STATE_HOME": tmp}, clear=False):
                frontend_state.clear_cache()
                frontend_state.set_value("notif.focus_mode", "off")
                # Gaming auto-DND active + live DND=true -> maps to "gaming" LIVE (no spurious DRIFT!)
                with patch.object(live_probe._ProbeContext, "_run", return_value=fake_dnd_on), \
                     patch.object(live_probe._ProbeContext, "perf_state",
                                  return_value={"mode": "gaming", "gaming_auto_dnd": True, "auto_dnd_restorable": True}):
                    lv = live_probe.probe_live_value("notif.focus_mode", mirror=False)
                    self.assertEqual(lv.value, "gaming")
                    self.assertEqual(lv.sync, live_probe.SYNC_LIVE)

                # Non-gaming + stored=off + live DND=true -> genuine DRIFT with key in detail
                with patch.object(live_probe._ProbeContext, "_run", return_value=fake_dnd_on), \
                     patch.object(live_probe._ProbeContext, "perf_state",
                                  return_value={"mode": "balanced", "gaming_auto_dnd": True, "auto_dnd_restorable": False}):
                    lv_drift = live_probe.probe_live_value("notif.focus_mode", mirror=False)
                    self.assertEqual(lv_drift.sync, live_probe.SYNC_DRIFT)
                    self.assertIn("notif.focus_mode", lv_drift.detail)

    def test_ddc_contrast_uses_backend_key_including_bus_zero(self):
        import brightness
        for bus_num in (29, 0):
            with self.subTest(bus=bus_num):
                live_probe._DDC_CACHE = (0.0, None)
                fake_state = {"devices": [{"backend": "ddc", "bus": bus_num}]}
                fake_get = type("Res", (), {"returncode": 0, "stdout": "VCP 12 C 64 100\n", "stderr": ""})()
                fake_set = type("Res", (), {"returncode": 0, "stdout": "", "stderr": ""})()
                with patch.object(brightness, "read_state", return_value=fake_state), \
                     patch.object(live_probe.shutil, "which", return_value="/usr/bin/ddcutil"), \
                     patch.object(live_probe.subprocess, "run", return_value=fake_get) as probe_run:
                    lv = live_probe._probe_ddc_contrast("display.ddc_contrast")
                    self.assertEqual(lv.value, 64)
                    self.assertEqual(lv.sync, live_probe.SYNC_LIVE)
                    self.assertIn("--bus", probe_run.call_args.args[0])
                    self.assertIn(str(bus_num), probe_run.call_args.args[0])

                with patch.object(brightness, "read_state", return_value=fake_state), \
                     patch.object(tweaks.shutil, "which", return_value="/usr/bin/ddcutil"), \
                     patch.object(tweaks.subprocess, "run", return_value=fake_set) as set_run:
                    ok, _msg = tweaks.set_ddc_contrast(75)
                    self.assertTrue(ok)
                    self.assertIn("--bus", set_run.call_args.args[0])
                    self.assertIn(str(bus_num), set_run.call_args.args[0])

    def test_tweaks_cli_accepts_both_ocr_subcommands(self):
        for cmd in ("ocr", "ocr-clipboard"):
            with patch.object(tweaks, "ocr_clipboard", return_value=(True, "ok")) as mock_ocr:
                self.assertEqual(tweaks.main([cmd]), 0)
                mock_ocr.assert_called_once_with()

    def test_proxy_settings_reject_newlines_and_update_dbus_env(self):
        cmds: list[list[str]] = []
        with tempfile.TemporaryDirectory(prefix="selandia-proxy-") as tmp:
            cfg = Path(tmp) / "cfg"
            st = Path(tmp) / "state"
            with patch.dict(os.environ, {"XDG_CONFIG_HOME": str(cfg), "XDG_STATE_HOME": str(st)}), \
                 patch.object(tweaks.shutil, "which", return_value="/usr/bin/fake"), \
                 patch.object(tweaks.subprocess, "run", side_effect=lambda argv, **_kw: cmds.append(list(argv))):
                frontend_state.clear_cache()
                frontend_state.set_value("net.proxy_mode", "manual")
                frontend_state.set_value("net.proxy_http", "127.0.0.1:7897\nEVIL=1")
                ok, _msg = tweaks.apply_proxy_settings()
                self.assertFalse(ok)
                self.assertFalse((cfg / "environment.d/95-selandia-proxy.conf").exists())

                frontend_state.set_value("net.proxy_http", "127.0.0.1:7897")
                ok, _msg = tweaks.apply_proxy_settings()
                self.assertTrue(ok)
                self.assertTrue(any(c[0] == "dbus-update-activation-environment" for c in cmds))

    def test_gaming_display_only_mangohud_never_pollutes_global_env_or_lutris(self):
        import gaming_backend
        with tempfile.TemporaryDirectory(prefix="selandia-gaming-env-") as tmp:
            cfg = Path(tmp) / "cfg"
            data_dir = Path(tmp) / "local/share"
            lutris_sys = data_dir / "lutris/system.yml"
            lutris_sys.parent.mkdir(parents=True)
            lutris_orig = "system:\n  gpu: card0\n"
            lutris_sys.write_text(lutris_orig, encoding="utf-8")
            with patch.dict(os.environ, {"XDG_CONFIG_HOME": str(cfg), "XDG_DATA_HOME": str(data_dir)}):
                state = {
                    "gaming.mangohud_preset": "full",
                    "gaming.mangohud_position": "bottom-right",
                }
                ok = gaming_backend.sync_mangohud_config(state, installed_pkgs={"mangohud"})
                self.assertTrue(ok)
                mh_text = gaming_backend.mangohud_conf_path().read_text(encoding="utf-8")
                directives = [ln.strip() for ln in mh_text.splitlines() if ln.strip() and not ln.strip().startswith("#")]
                self.assertIn("full", directives)
                self.assertIn("position=bottom-right", directives)
                self.assertFalse(any(d.startswith(("fps_limit", "vsync")) for d in directives))
                # Least-change policy: never generate global session env files, wrapper scripts, or Lutris overrides.
                self.assertFalse(gaming_backend.legacy_global_env_path().exists())
                self.assertFalse(gaming_backend.legacy_runner_env_path().exists())
                self.assertFalse(gaming_backend.legacy_runner_script_path().exists())
                self.assertEqual(lutris_sys.read_text(encoding="utf-8"), lutris_orig)
                probed = gaming_backend.read_applied_state()
                self.assertEqual(probed["gaming.mangohud_preset"]["value"], "full")
                self.assertEqual(probed["gaming.mangohud_preset"]["sync"], "live")
                self.assertEqual(probed["gaming.mangohud_position"]["value"], "bottom-right")
                self.assertTrue(gaming_backend.audit_global_conflicts(session_env={})["clean"])

    def test_validate_and_reload_niri_stages_without_touching_live_file_on_error(self):
        with tempfile.TemporaryDirectory(prefix="selandia-stage-niri-") as tmp:
            base = Path(tmp) / "niri"
            (base / "conf").mkdir(parents=True)
            (base / "config.kdl").write_text('include "conf/input.kdl"\n', encoding="utf-8")
            target = base / "conf/input.kdl"
            original = "input {\n    keyboard {}\n}\n"
            target.write_text(original, encoding="utf-8")
            fake_bad = type("Res", (), {"returncode": 1, "stdout": "", "stderr": "syntax error"})()
            with patch.object(tweaks, "BASE", base), \
                 patch.object(tweaks.shutil, "which", return_value="/usr/bin/niri"), \
                 patch.object(tweaks.subprocess, "run", return_value=fake_bad) as mock_run:
                ok, msg = tweaks._validate_and_reload_niri(target, "broken {{{")
            self.assertFalse(ok)
            self.assertIn("syntax error", msg)
            # Validation ran against a staged copy, never the live config path.
            self.assertNotEqual(mock_run.call_args.args[0][-1], str(base / "config.kdl"))
            self.assertEqual(target.read_text(encoding="utf-8"), original)

    def test_cliphist_store_blocks_password_manager_hint_even_under_sigpipe(self):
        import subprocess
        script = Path(__file__).resolve().parent.parent / "niri/scripts/cliphist-store"
        with tempfile.TemporaryDirectory(prefix="selandia-cliphist-") as tmp:
            bin_dir = Path(tmp) / "bin"
            bin_dir.mkdir()
            marker = Path(tmp) / "stored"
            # Emit x-kde-passwordManagerHint followed by >128KB of extra types to force SIGPIPE on grep -q
            wl_paste = bin_dir / "wl-paste"
            wl_paste.write_text(
                "#!/usr/bin/env bash\n"
                "echo 'x-kde-passwordManagerHint'\n"
                "python3 -c \"print('\\n'.join(f'text/x-pad-{i}' for i in range(15000)))\"\n",
                encoding="utf-8",
            )
            wl_paste.chmod(0o755)
            cliphist = bin_dir / "cliphist"
            cliphist.write_text(
                f"#!/usr/bin/env bash\necho LEAKED > {str(marker)!r}\n",
                encoding="utf-8",
            )
            cliphist.chmod(0o755)
            env = dict(os.environ, PATH=f"{bin_dir}:{os.environ.get('PATH', '')}")
            cp = subprocess.run([str(script)], input="super-secret-password", text=True, env=env, capture_output=True, timeout=5)
            self.assertEqual(cp.returncode, 0)
            self.assertFalse(marker.exists(), "Secret leaked into cliphist store due to SIGPIPE/pipefail!")

    def test_waydroid_multiwindow_probe_uses_waydroid_status(self):
        fake_running = type("Res", (), {"returncode": 0, "stdout": "Session:\tRUNNING\nContainer:\tRUNNING\n", "stderr": ""})()
        fake_stopped = type("Res", (), {"returncode": 0, "stdout": "Session:\tSTOPPED\nContainer:\tSTOPPED\n", "stderr": ""})()
        fake_prop = type("Res", (), {"returncode": 0, "stdout": "true\n", "stderr": ""})()

        def fake_run_ok(argv, **_kw):
            return fake_running if argv[:2] == ["waydroid", "status"] else fake_prop

        with patch.object(live_probe.shutil, "which", return_value="/usr/bin/waydroid"), \
             patch.object(live_probe._ProbeContext, "_run", side_effect=fake_run_ok):
            lv = live_probe.probe_live_value("gaming.waydroid_multiwindow", mirror=False)
            self.assertEqual(lv.sync, live_probe.SYNC_LIVE)
            self.assertTrue(lv.value)

        with patch.object(live_probe.shutil, "which", return_value="/usr/bin/waydroid"), \
             patch.object(live_probe._ProbeContext, "_run", return_value=fake_stopped):
            lv2 = live_probe.probe_live_value("gaming.waydroid_multiwindow", mirror=False)
            self.assertEqual(lv2.sync, live_probe.SYNC_UNKNOWN)

    def test_ddc_contrast_write_invalidates_probe_cache(self):
        import brightness
        live_probe._DDC_CACHE = (9999999999.0, live_probe.LiveValue(
            key="displays.ddc_contrast", value=64, disk=None, sync=live_probe.SYNC_LIVE,
            source="cached", config_id=None, path=None, line=None,
        ))
        fake_state = {"devices": [{"backend": "ddc", "bus": 29}]}
        fake_set = type("Res", (), {"returncode": 0, "stdout": "", "stderr": ""})()
        with patch.object(brightness, "read_state", return_value=fake_state), \
             patch.object(tweaks.shutil, "which", return_value="/usr/bin/ddcutil"), \
             patch.object(tweaks.subprocess, "run", return_value=fake_set):
            ok, _ = tweaks.set_ddc_contrast(78)
        self.assertTrue(ok)
        self.assertEqual(live_probe._DDC_CACHE, (0.0, None))

    def test_gaming_audit_and_cleanup_removes_legacy_global_overrides_safely(self):
        import gaming_backend
        with tempfile.TemporaryDirectory(prefix="selandia-gaming-clean-") as tmp:
            cfg = Path(tmp) / "cfg"
            data_dir = Path(tmp) / "local/share"
            with patch.dict(os.environ, {"XDG_CONFIG_HOME": str(cfg), "XDG_DATA_HOME": str(data_dir)}):
                for p, content in (
                    (gaming_backend.legacy_global_env_path(), "PROTON_USE_NTSYNC=1\nSELANDIA_UPSCALER=fsr\n"),
                    (gaming_backend.legacy_runner_env_path(), "MANGOHUD=1\n"),
                    (gaming_backend.legacy_runner_script_path(), "#!/usr/bin/env bash\n"),
                ):
                    p.parent.mkdir(parents=True, exist_ok=True)
                    p.write_text(content, encoding="utf-8")
                mh = gaming_backend.mangohud_conf_path()
                mh.parent.mkdir(parents=True, exist_ok=True)
                mh.write_text(
                    "# Managed by Selandia Control Center (Gaming)\nfull\nposition=top-left\nvsync=2\nfps_limit=120\n",
                    encoding="utf-8",
                )

                dirty = gaming_backend.audit_global_conflicts(
                    session_env={"PROTON_USE_NTSYNC": "1", "SELANDIA_UPSCALER": "fsr"}
                )
                self.assertFalse(dirty["clean"])
                self.assertEqual(len(dirty["stale_files"]), 3)
                self.assertEqual(dirty["polluted_vars"], ["PROTON_USE_NTSYNC", "SELANDIA_UPSCALER"])
                self.assertTrue(dirty["mangohud_timing_override"])

                calls: list[list[str]] = []
                env_state = {"PROTON_USE_NTSYNC": "1", "SELANDIA_UPSCALER": "fsr"}

                def fake_run(cmd, **_kw):
                    calls.append(list(cmd))
                    if cmd[:3] == ["systemctl", "--user", "unset-environment"]:
                        for var in cmd[3:]:
                            env_state.pop(var, None)
                    return type("R", (), {"returncode": 0, "stdout": "", "stderr": ""})()

                with patch.object(gaming_backend.shutil, "which", return_value="/usr/bin/systemctl"), \
                     patch.object(gaming_backend, "_systemd_user_env", side_effect=lambda: dict(env_state)), \
                     patch.object(gaming_backend.subprocess, "run", side_effect=fake_run):
                    res = gaming_backend.clean_legacy_global_overrides(touch_systemd=True)

                self.assertEqual(len(res["removed_files"]), 3)
                self.assertEqual(res["unset_vars"], ["PROTON_USE_NTSYNC", "SELANDIA_UPSCALER"])
                self.assertTrue(res["stripped_mangohud_timing"])
                self.assertTrue(res["audit"]["clean"])
                cleaned_mh = mh.read_text(encoding="utf-8")
                self.assertIn("position=top-left", cleaned_mh)
                self.assertNotIn("vsync=", cleaned_mh)
                self.assertNotIn("fps_limit=", cleaned_mh)
                self.assertIn(["systemctl", "--user", "daemon-reload"], calls)
                self.assertIn(["systemctl", "--user", "unset-environment", "PROTON_USE_NTSYNC", "SELANDIA_UPSCALER"], calls)
                self.assertLess(
                    calls.index(["systemctl", "--user", "daemon-reload"]),
                    calls.index(["systemctl", "--user", "unset-environment", "PROTON_USE_NTSYNC", "SELANDIA_UPSCALER"]),
                )

                # User-authored MangoHud.conf (without Selandia header) must be audited but NEVER overwritten.
                mh.write_text("# My custom hand-written config\nfps_limit=90\n", encoding="utf-8")
                res_custom = gaming_backend.clean_legacy_global_overrides(touch_systemd=False)
                self.assertFalse(res_custom["stripped_mangohud_timing"])
                self.assertTrue(res_custom["audit"]["mangohud_timing_override"])
                self.assertIn("fps_limit=90", mh.read_text(encoding="utf-8"))

    def test_night_light_and_component_preferences_enforce_0600_mode(self):
        import night_light, component_preferences
        with tempfile.TemporaryDirectory(prefix="selandia-perms-") as tmp:
            with patch.dict(os.environ, {"XDG_STATE_HOME": tmp}):
                night_light.save_settings({"enabled": True, "kelvin": 4200, "schedule": False, "start_hour": 21, "end_hour": 7})
                self.assertEqual(night_light.state_path().stat().st_mode & 0o777, 0o600)
                self.assertFalse(night_light.state_path().with_suffix(".tmp").exists())
                component_preferences.choose("bar", "eww", restart=False)
                self.assertEqual(component_preferences.path().stat().st_mode & 0o777, 0o600)

    def test_apply_value_rolls_back_frontend_state_on_backend_failure(self):
        import capability_registry
        with tempfile.TemporaryDirectory(prefix="selandia-rb-") as tmp:
            with patch.dict(os.environ, {"XDG_STATE_HOME": tmp}), \
                 patch.object(tweaks, "set_ddc_contrast", return_value=(False, "ddc error")):
                frontend_state.clear_cache()
                frontend_state.set_value("displays.ddc_contrast", 50)
                ok, _ = capability_registry.apply_value("displays.ddc_contrast", 85, installed_pkgs={"ddcutil"})
                self.assertFalse(ok)
                self.assertEqual(frontend_state.get("displays.ddc_contrast"), 50)

    def test_proxy_verify_after_write_normalizes_scheme_and_ui_uses_manual(self):
        import omni_ui
        net_src = (Path(__file__).resolve().parent.parent / "niri/shell/panel_network.py").read_text(encoding="utf-8")
        self.assertIn('("manual",', net_src)
        self.assertNotIn('("http", tr("Manual Proxy"', net_src)
        fake_lv = live_probe.LiveValue(
            key="net.proxy_http", value="127.0.0.1:7897", disk="127.0.0.1:7897",
            sync=live_probe.SYNC_LIVE, source="95-selandia-proxy.conf", config_id="desk.proxy", path=None, line=None,
        )
        with patch.object(omni_ui.capability_registry, "probe_live_value", return_value=fake_lv):
            _lv, drifted = omni_ui._verify_after_write("net.proxy_http", "http://127.0.0.1:7897")
            self.assertFalse(drifted)

    def test_swaync_timeout_regenerates_theme_swaync_json(self):
        import json
        with tempfile.TemporaryDirectory(prefix="selandia-swaync-") as tmp:
            base = Path(tmp) / "niri"
            (base / "swaync").mkdir(parents=True)
            (base / "theme").mkdir(parents=True)
            (base / "swaync/config.json").write_text(
                '{"timeout": 6, "timeout-low": 4, "widget-config": {"title": {}, "dnd": {}}}\n',
                encoding="utf-8",
            )
            (base / "theme/swaync.json").write_text(
                '{"timeout": 6, "timeout-low": 4, "widget-config": {"title": {}, "dnd": {}}}\n',
                encoding="utf-8",
            )
            with patch.object(tweaks, "BASE", base), \
                 patch.object(tweaks.shutil, "which", return_value=None):
                ok, _ = tweaks.set_swaync_timeout(10)
            self.assertTrue(ok)
            self.assertEqual(json.loads((base / "swaync/config.json").read_text())["timeout"], 10)
            self.assertEqual(json.loads((base / "theme/swaync.json").read_text())["timeout"], 10)
            lv = live_probe.probe_live_value("notif.toast_timeout", base=base, mirror=False)
            self.assertEqual(lv.sync, live_probe.SYNC_LIVE)
            self.assertEqual(lv.value, 10)


if __name__ == "__main__":
    unittest.main()
