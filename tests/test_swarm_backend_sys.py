"""Regression tests for backend-sys audit, security hardening, concurrency, and refactoring."""
from __future__ import annotations

import json
import math
import os
from pathlib import Path
import shutil
import stat
import struct
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest.mock import MagicMock, patch

ROOT = Path(__file__).resolve().parents[1]
SHELL_DIR = ROOT / "niri/shell"
if str(SHELL_DIR) not in sys.path:
    sys.path.insert(0, str(SHELL_DIR))

import _sys_common
import _sys_gpu_waydroid
import _sys_perf_rules
import _sys_tweaks_formats
import background_tasks
import bluetooth_backend
import bluetooth_policy
import capability_registry
import gaming_backend
import gpu_metrics
import gpu_routing_backend
import i18n
import io_utils
import journal_backend
import lock_client
import lock_session
import metrics
import network_backend
import package_docker_backend
import performance_backend
import polkit_helper
import process_backend
import reload_components
import security_backend
import session_cleanup
import session_identity
import session_settings
import sleep_guard
import software_deps
import storage_backend
import system_audit
import system_info
import system_settings
import system_tweaks_backend
import systemd_backend


class IoUtilsAndLockingTests(unittest.TestCase):
    def test_file_lock_rejects_fifo_without_blocking(self):
        with tempfile.TemporaryDirectory(prefix="selandia-fifo-") as td:
            fifo = Path(td) / "evil.lock"
            os.mkfifo(fifo, 0o600)
            error_box: list[BaseException] = []

            def _try_lock() -> None:
                try:
                    with io_utils.file_lock(fifo):
                        pass
                except BaseException as exc:
                    error_box.append(exc)

            worker = threading.Thread(target=_try_lock, daemon=True)
            worker.start()
            worker.join(timeout=2.0)
            self.assertFalse(worker.is_alive(), "file_lock blocked on FIFO")
            self.assertEqual(len(error_box), 1)
            self.assertIsInstance(error_box[0], OSError)

    def test_file_lock_rejects_symlink(self):
        with tempfile.TemporaryDirectory(prefix="selandia-sym-") as td:
            real = Path(td) / "real.txt"
            real.write_text("ok", encoding="utf-8")
            link = Path(td) / "link.lock"
            link.symlink_to(real)
            with self.assertRaises(OSError):
                with io_utils.file_lock(link):
                    pass

    def test_stage_bytes_applies_mode_and_persists_content(self):
        with tempfile.TemporaryDirectory(prefix="selandia-stage-") as td:
            target = Path(td) / "cfg.conf"
            staged = io_utils.stage_bytes(target, b"hello=1\n", 0o640)
            try:
                self.assertEqual(staged.read_bytes(), b"hello=1\n")
                self.assertEqual(stat.S_IMODE(staged.lstat().st_mode), 0o640)
            finally:
                staged.unlink(missing_ok=True)

    def test_verify_pid_cmdline_reads_proc_stat_only_once(self):
        pid = os.getpid()
        parsed = io_utils.read_proc_stat_fields(pid)
        self.assertIsNotNone(parsed)
        assert parsed is not None
        with patch.object(io_utils, "read_proc_stat_fields", wraps=io_utils.read_proc_stat_fields) as spy:
            io_utils.verify_pid_cmdline(pid, "python", starttime=parsed[1])
            self.assertEqual(spy.call_count, 1)

    def test_trim_log_tail_bounded_and_refuses_symlink(self):
        with tempfile.TemporaryDirectory(prefix="selandia-log-") as td:
            log = Path(td) / "test.log"
            payload = (b"A" * 4000) + (b"B" * 1000)
            log.write_bytes(payload)
            _sys_common.trim_log_tail(log, 2000, atomic=True)
            trimmed = log.read_bytes()
            self.assertEqual(len(trimmed), 1000)
            self.assertEqual(trimmed, b"B" * 1000)

            link = Path(td) / "sym.log"
            link.symlink_to(log)
            _sys_common.trim_log_tail(link, 100, atomic=False)
            self.assertEqual(log.read_bytes(), b"B" * 1000)


class PowerLockDeadlockAndSessionTests(unittest.TestCase):
    def test_save_power_with_reload_does_not_self_deadlock(self):
        with tempfile.TemporaryDirectory(prefix="selandia-pwr-") as td:
            root = Path(td)
            state_home = root / "state"
            base = root / "niri"
            (base / "swayidle").mkdir(parents=True)
            (base / "swayidle/config").write_text("timeout 300 'lock'\n", encoding="utf-8")
            done = threading.Event()
            errors: list[BaseException] = []

            def _run() -> None:
                try:
                    with patch.dict(os.environ, {"XDG_STATE_HOME": str(state_home)}), \
                         patch.object(sleep_guard, "_unit", return_value={"ActiveState": "active", "LoadState": "loaded"}), \
                         patch.object(sleep_guard, "_service", return_value=""):
                        system_settings.save_power(
                            {"lock_minutes": 5, "screen_minutes": 10, "suspend_minutes": 0},
                            base=base,
                            reload=True,
                        )
                except BaseException as exc:
                    errors.append(exc)
                finally:
                    done.set()

            thread = threading.Thread(target=_run, daemon=True)
            thread.start()
            self.assertTrue(done.wait(timeout=3.0), "save_power(reload=True) self-deadlocked on power.lock")
            self.assertEqual(errors, [])

    def test_empty_xdg_config_home_falls_back_to_home(self):
        expected = (Path.home() / ".config").absolute()
        with patch.dict(os.environ, {"XDG_CONFIG_HOME": "   "}):
            self.assertEqual(system_settings.config_home(), expected)
            self.assertEqual(session_cleanup.config_home(), expected)
            self.assertEqual(system_tweaks_backend._xdg_config(), expected)

    def test_session_settings_rejects_empty_or_nul_symlink_record(self):
        with tempfile.TemporaryDirectory(prefix="selandia-ss-") as td:
            home = Path(td) / "cfg"
            home.mkdir()
            state = Path(td) / "backup.json"
            for bad_link in ("", "/dev/null\x00evil"):
                state.write_text(json.dumps({
                    "version": 1,
                    "config_home": str(home),
                    "files": {
                        "systemd/user/swaync.service": {
                            "before": {"link": bad_link},
                            "applied": None,
                        }
                    },
                }), encoding="utf-8")
                with self.assertRaises(RuntimeError):
                    session_settings.load(home, state_path=state)

    def test_lock_session_display_identity_missing_runtime_raises_runtime_error(self):
        with self.assertRaises(RuntimeError):
            lock_session.display_identity({})
        self.assertIsNone(lock_session.process_identity("self"))
        self.assertIsNone(lock_session.process_identity(True))
        self.assertIsNone(lock_session.process_identity(-5))

    def test_lock_client_rejects_nul_in_config_path(self):
        with self.assertRaises(ValueError):
            lock_client.validate_request({
                "version": 1,
                "display": "/run/user/1000/wayland-1",
                "locker": ["swaylock"],
                "config": "/etc/passwd\x00.conf",
                "timeout": 10,
                "environment": {},
            })

    def test_session_identity_rejects_nul_env_and_uses_unsigned_ucred(self):
        self.assertFalse(session_identity.owns_session(environment={
            "NIRI_SOCKET": "/run/user/1000/niri\x00.sock",
            "WAYLAND_DISPLAY": "wayland-1",
            "XDG_RUNTIME_DIR": "/run/user/1000",
        }))
        packed = struct.pack("iII", 1234, 3_000_000_000, 3_000_000_001)
        fake_sock = MagicMock()
        fake_sock.__enter__.return_value = fake_sock
        fake_sock.getsockopt.return_value = packed
        with patch.object(session_identity.socket, "socket", return_value=fake_sock):
            pid, uid, gid = session_identity.peer("/tmp/fake.sock")
        self.assertEqual((pid, uid, gid), (1234, 3_000_000_000, 3_000_000_001))


class GpuRoutingAndWaydroidTests(unittest.TestCase):
    def test_prefer_chinese_honors_i18n_language_override(self):
        prev = i18n._language_override
        try:
            with patch.dict(os.environ, {"LC_ALL": "en_US.UTF-8", "LANG": "en_US.UTF-8"}):
                i18n.set_language("zh_CN")
                self.assertTrue(gpu_routing_backend._prefer_chinese())
            with patch.dict(os.environ, {"LC_ALL": "zh_CN.UTF-8", "LANG": "zh_CN.UTF-8"}):
                i18n.set_language("en_US")
                self.assertFalse(gpu_routing_backend._prefer_chinese())
        finally:
            i18n.set_language(prev)

    def test_set_app_gpu_preference_rejects_symlink_user_desktop(self):
        with tempfile.TemporaryDirectory(prefix="selandia-gpu-sym-") as td:
            root = Path(td)
            u_dir = root / "user"
            s_dir = root / "sys"
            u_dir.mkdir()
            s_dir.mkdir()
            outside = root / "outside.desktop"
            outside.write_text("[Desktop Entry]\nType=Application\nName=X\nExec=x\n", encoding="utf-8")
            (u_dir / "app.desktop").symlink_to(outside)
            with self.assertRaises(OSError):
                gpu_routing_backend.set_app_gpu_preference(
                    "app.desktop",
                    "dgpu",
                    user_dir=u_dir,
                    system_dirs=[s_dir],
                    manifest_path=root / "manifest.json",
                    refresh_db=False,
                )
            self.assertNotIn("gpu-run", outside.read_text(encoding="utf-8"))

    def test_patch_waydroid_gpu_files_rolls_back_on_verification_failure(self):
        with tempfile.TemporaryDirectory(prefix="selandia-wd-rb-") as td:
            wd = Path(td) / "waydroid"
            (wd / "lxc/waydroid").mkdir(parents=True)
            cfg = wd / "waydroid.cfg"
            prop = wd / "waydroid_base.prop"
            nodes = wd / "lxc/waydroid/config_nodes"
            orig_cfg = "[waydroid]\ndrm_device = /dev/dri/renderD128\n"
            orig_prop = "gralloc.gbm.device=/dev/dri/renderD128\n"
            orig_nodes = "lxc.mount.entry = /dev/dri/renderD128 dev/dri/renderD128 none bind,create=file,optional 0 0\n"
            cfg.write_text(orig_cfg, encoding="utf-8")
            prop.write_text(orig_prop, encoding="utf-8")
            nodes.write_text(orig_nodes, encoding="utf-8")
            target = {
                "pci_slot": "0000:03:00.0",
                "render_node": "/dev/dri/renderD129",
                "vendor_id": "8086",
                "name": "Arc B580",
            }
            with patch.object(_sys_gpu_waydroid, "_verify_patched_files", side_effect=RuntimeError("verify boom")):
                with self.assertRaisesRegex(RuntimeError, "verify boom"):
                    gpu_routing_backend.patch_waydroid_gpu_files(
                        target,
                        waydroid_dir=wd,
                        pin_script=Path(td) / "missing-pin.sh",
                    )
            self.assertEqual(cfg.read_text(encoding="utf-8"), orig_cfg)
            self.assertEqual(prop.read_text(encoding="utf-8"), orig_prop)
            self.assertEqual(nodes.read_text(encoding="utf-8"), orig_nodes)

    def test_probe_lspci_names_returns_isolated_copy_under_concurrency(self):
        old_cache = gpu_routing_backend._LSPCI_CACHE
        try:
            gpu_routing_backend._LSPCI_CACHE = None
            fake_out = '0000:03:00.0 "VGA compatible controller" "Intel Corporation" "Battlemage G21 [Arc B580]"\n'
            with patch.object(gpu_routing_backend.shutil, "which", return_value="/usr/bin/lspci"), \
                 patch.object(gpu_routing_backend.subprocess, "run", return_value=MagicMock(returncode=0, stdout=fake_out)):
                first = gpu_routing_backend._probe_lspci_names()
                first["0000:99:00.0"] = "mutated"
                second = gpu_routing_backend._probe_lspci_names()
                self.assertNotIn("0000:99:00.0", second)
                self.assertEqual(second["0000:03:00.0"], "Intel Arc B580 (Battlemage G21)")
        finally:
            gpu_routing_backend._LSPCI_CACHE = old_cache


class PerformanceBackendTests(unittest.TestCase):
    def test_clone_policy_isolates_cached_state(self):
        with tempfile.TemporaryDirectory(prefix="selandia-perf-") as td:
            with patch.dict(os.environ, {"XDG_STATE_HOME": td}):
                performance_backend._save_state({
                    **performance_backend.DEFAULT_POLICY,
                    "app_rules": [{
                        "id": "app:demo", "label": "Demo", "match": "demo", "title": "",
                        "aliases": ["d1"], "mode": "gaming", "enabled": True,
                        "match_process": False, "icon": "",
                    }],
                    "auto_vrr_outputs": ["DP-1"],
                })
                first = performance_backend._load_saved()
                first["app_rules"][0]["aliases"].append("evil")
                first["app_rules"].append({"id": "extra"})
                first["auto_vrr_outputs"].append("HDMI-1")
                second = performance_backend._load_saved()
                self.assertEqual(len(second["app_rules"]), 1)
                self.assertEqual(second["app_rules"][0]["aliases"], ["d1"])
                self.assertEqual(second["auto_vrr_outputs"], ["DP-1"])

    def test_detect_workload_compiled_matches_semantics(self):
        self.assertEqual(performance_backend.detect_workload({"app_id": "firefox", "title": "Cyberpunk Wiki"})[0], "work")
        self.assertEqual(performance_backend.detect_workload({"app_id": "org.mozilla.firefox", "title": "Genshin"})[0], "work")
        self.assertEqual(performance_backend.detect_workload({"app_id": "steam_app_1091500", "title": "Cyberpunk"})[0], "gaming")
        self.assertEqual(performance_backend.detect_workload({"app_id": "custom", "title": "Hollow_Knight"})[0], "gaming")
        self.assertEqual(performance_backend.detect_workload({"app_id": "cs2", "title": "Counter-Strike"})[0], "gaming")
        self.assertEqual(performance_backend.detect_workload({"app_id": "writer", "title": "Notes about cs2"})[0], "work")
        self.assertEqual(performance_backend.detect_workload(None, gamemode_active=True)[0], "gaming")

    def test_apply_niri_vrr_rejects_flag_injection_output_names(self):
        calls = []
        fake_outputs = {
            "--help": {"vrr_supported": True, "vrr_enabled": False},
            "DP-1": {"vrr_supported": True, "vrr_enabled": False},
        }
        with patch.dict(os.environ, {"NIRI_SOCKET": "/tmp/fake.sock"}), \
             patch.object(performance_backend.shutil, "which", return_value="/usr/bin/niri"), \
             patch("niri_events.request", return_value=fake_outputs), \
             patch.object(performance_backend.subprocess, "run", side_effect=lambda argv, **kw: (calls.append(argv), MagicMock(returncode=0))[1]):
            changed, toggled = performance_backend._apply_niri_vrr(True, {"auto_vrr_outputs": []})
        self.assertTrue(changed)
        self.assertEqual(toggled, ["DP-1"])
        self.assertEqual(len(calls), 1)
        self.assertEqual(calls[0][3], "DP-1")

    def test_list_selectable_apps_reads_pid_comm_once_per_window(self):
        windows = [{"app_id": "demo", "title": "Demo", "pid": 4242}]
        with patch.object(performance_backend, "list_app_rules", return_value=[{
            "id": "win:demo", "label": "demo", "match": "demo", "title": "",
            "aliases": [], "mode": "gaming", "enabled": True, "match_process": False, "icon": "",
        }]), patch.object(performance_backend, "_read_pid_comm", return_value="demo") as spy:
            result = performance_backend.list_selectable_apps(running_windows=windows, installed_apps=[])
        self.assertEqual(spy.call_count, 1)
        self.assertTrue(result["rules"][0]["is_running"])


class SystemTweaksHardeningTests(unittest.TestCase):
    def test_apply_proxy_settings_rejects_bad_ports_before_writing(self):
        with tempfile.TemporaryDirectory(prefix="selandia-proxy-") as td:
            cfg = Path(td)
            for bad_http, bad_socks in (
                ("127.0.0.1:99999", ""),
                ("127.0.0.1:0", ""),
                ("127.0.0.1:abc", ""),
                ("127.0.0.1:7897", "127.0.0.1:70000"),
                ("127.0.0.1:7897", "127.0.0.1:notaport"),
            ):
                fake_state = {
                    "net.proxy_mode": "manual",
                    "net.proxy_http": bad_http,
                    "net.proxy_socks": bad_socks,
                    "net.proxy_bypass": "localhost",
                }
                with patch.dict(os.environ, {"XDG_CONFIG_HOME": str(cfg)}), \
                     patch("frontend_state.get", side_effect=lambda k, d=None: fake_state.get(k, d)), \
                     patch.object(system_tweaks_backend.subprocess, "run") as spy_run:
                    ok, _msg = system_tweaks_backend.apply_proxy_settings()
                self.assertFalse(ok, f"Should reject {(bad_http, bad_socks)}")
                self.assertFalse((cfg / "environment.d/95-selandia-proxy.conf").exists())
                spy_run.assert_not_called()

    def test_validate_proxy_config_strips_credentials_and_brackets_ipv6(self):
        _pairs, _unset, display = _sys_tweaks_formats.validate_proxy_config(
            "http://alice:s3cr3t@[::1]:8080", "", "localhost",
        )
        self.assertEqual(display, "http://[::1]:8080")
        self.assertNotIn("s3cr3t", display)
        self.assertNotIn("alice", display)

    def test_compositor_tweaks_and_radius_reject_bool_and_non_finite(self):
        with tempfile.TemporaryDirectory(prefix="selandia-kdl-") as td:
            base = Path(td)
            (base / "conf").mkdir()
            (base / "conf/animations.kdl").write_text("animations {\n    slowdown 1.0\n}\n", encoding="utf-8")
            (base / "conf/windows.kdl").write_text("window-rule {\n    geometry-corner-radius 12\n}\n", encoding="utf-8")
            with patch.object(system_tweaks_backend, "BASE", base):
                for bad in (True, float("nan"), float("inf"), float("-inf"), "bad"):
                    ok, _ = system_tweaks_backend.set_compositor_tweaks(anim_speed=bad)  # type: ignore[arg-type]
                    self.assertFalse(ok)
                self.assertFalse(system_tweaks_backend.set_compositor_tweaks(overview_zoom=True)[0])
                self.assertFalse(system_tweaks_backend.set_window_corner_radius(True)[0])
                self.assertFalse(system_tweaks_backend.set_window_corner_radius("abc")[0])  # type: ignore[arg-type]

    def test_subprocess_timeout_returns_error_tuple(self):
        timeout_err = subprocess.TimeoutExpired(cmd=["x"], timeout=3)
        with patch.object(system_tweaks_backend.shutil, "which", return_value="/usr/bin/fake"), \
             patch.object(system_tweaks_backend.subprocess, "run", side_effect=timeout_err):
            self.assertFalse(system_tweaks_backend.set_mic_muted(True)[0])
            self.assertFalse(system_tweaks_backend.set_user_service("syncthing.service", True)[0])
            self.assertFalse(system_tweaks_backend.set_clip_store_images(True)[0])

    def test_atomic_write_rejects_symlink(self):
        with tempfile.TemporaryDirectory(prefix="selandia-aw-") as td:
            real = Path(td) / "real.conf"
            real.write_text("orig", encoding="utf-8")
            link = Path(td) / "link.conf"
            link.symlink_to(real)
            with self.assertRaises(OSError):
                system_tweaks_backend._atomic_write(link, "pwned")
            self.assertEqual(real.read_text(encoding="utf-8"), "orig")

    def test_format_rgb_color_rejects_nan(self):
        self.assertEqual(_sys_tweaks_formats.format_rgb_color([1.0, 0.0, 0.5], "hex"), "#FF0080")
        self.assertEqual(_sys_tweaks_formats.format_rgb_color([1.0, 0.0, 0.0], "rgb"), "rgb(255, 0, 0)")
        self.assertEqual(_sys_tweaks_formats.format_rgb_color([0.0, 1.0, 0.0], "hsl"), "hsl(120, 100%, 50%)")
        with self.assertRaises(ValueError):
            _sys_tweaks_formats.format_rgb_color([float("nan"), 0.0, 0.0], "hex")


class NetworkSecurityServiceBackendTests(unittest.TestCase):
    def test_nmcli_passwd_file_redacts_secret_in_error_and_validates_key(self):
        secret = "SuperSecretWiFiPass!987"
        with patch.object(network_backend, "_run", side_effect=RuntimeError(f"bad secret {secret} rejected")):
            with self.assertRaises(RuntimeError) as ctx:
                network_backend._run_with_passwd_file(["connection", "up", "id", "Home"], "802-11-wireless-security.psk", secret)
        self.assertNotIn(secret, str(ctx.exception))
        self.assertIn("[REDACTED]", str(ctx.exception))

        with self.assertRaises(ValueError):
            network_backend._run_with_passwd_file(["connection", "up"], "bad:key", "pw")

    def test_network_read_state_unescapes_mac_address(self):
        def fake_run(argv, **_kw):
            if argv[:2] == ["radio", "wifi"]:
                return "disabled\n"
            if "connection" in argv:
                return ""
            if "status" in argv:
                return "eth0:ethernet:connected:Wired\n"
            if "show" in argv:
                return "GENERAL.DEVICE:eth0\nGENERAL.HWADDR:AA\\:BB\\:CC\\:DD\\:EE\\:FF\n"
            return ""

        with patch.object(network_backend.shutil, "which", return_value="/usr/bin/nmcli"), \
             patch.object(network_backend, "_run", side_effect=fake_run):
            state = network_backend.read_state()
        self.assertEqual(state["active"][0]["mac"], "AA:BB:CC:DD:EE:FF")

    def test_journal_invalid_unit_returns_empty_without_spawning_journalctl(self):
        with patch.object(journal_backend.shutil, "which", return_value="/usr/bin/journalctl"), \
             patch.object(journal_backend.subprocess, "run") as spy:
            self.assertEqual(journal_backend.read_logs(unit="../../etc/passwd"), [])
            self.assertEqual(journal_backend.read_logs(unit="--system"), [])
            spy.assert_not_called()

    def test_journal_tolerates_non_dict_json_and_bad_byte_message(self):
        stdout = '123\n{"MESSAGE": [999, "bad"], "PRIORITY": "3", "SYSLOG_IDENTIFIER": "app"}\n'
        with patch.object(journal_backend.shutil, "which", return_value="/usr/bin/journalctl"), \
             patch.object(journal_backend.subprocess, "run", return_value=MagicMock(returncode=0, stdout=stdout)):
            entries = journal_backend.read_logs()
        self.assertEqual(len(entries), 1)
        self.assertEqual(entries[0]["level"], "err")

    def test_systemd_list_units_validates_limit_and_malformed_json(self):
        for bad_limit in (0, -3, True, "10"):
            with self.assertRaises(ValueError):
                systemd_backend.list_units("user", limit=bad_limit)  # type: ignore[arg-type]
        with patch.object(systemd_backend, "_systemctl", side_effect=[
            MagicMock(returncode=0, stdout='["bad", {"unit": "a.service", "active": "active", "sub": "running", "description": "A"}]', stderr=""),
            MagicMock(returncode=0, stdout='["bad", {"unit_file": "a.service", "state": "enabled"}]', stderr=""),
        ]):
            rows = systemd_backend.list_units("user", limit=5)
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["unit"], "a.service")

    def test_security_backend_handles_systemctl_and_pgrep_timeouts(self):
        err = subprocess.TimeoutExpired(cmd=["x"], timeout=3)
        with patch.object(security_backend.shutil, "which", return_value="/usr/bin/fake"), \
             patch.object(security_backend.subprocess, "run", side_effect=err):
            ufw = security_backend.read_ufw()
            acct = security_backend.read_account_state()
        self.assertTrue(ufw["installed"])
        self.assertFalse(acct["polkit_running"])
        self.assertFalse(acct["keyring_running"])

    def test_polkit_helper_bounds_rule_num_and_exports_unit_validator(self):
        with self.assertRaises(ValueError):
            polkit_helper.ufw_command(["delete", "9999999"])
        self.assertTrue(polkit_helper.is_valid_unit_name("selandia-niri@waybar.service"))
        self.assertFalse(polkit_helper.is_valid_unit_name("../evil.service"))
        self.assertFalse(polkit_helper.is_valid_unit_name("--help"))

    def test_storage_and_docker_tolerate_malformed_fields(self):
        sample = json.dumps({"blockdevices": [{"name": "sda", "type": "disk", "size": "not-a-num", "children": []}]})
        with patch.object(storage_backend, "_capture", return_value=sample):
            disks = storage_backend.read_disks()
        self.assertEqual(disks[0]["size"], 0)

        with patch.object(package_docker_backend.shutil, "which", return_value="/usr/bin/docker"), \
             patch.object(package_docker_backend, "_capture", return_value=(0, '"str"\n{"ID":"1","Names":"web","State":"running"}\n', "")):
            st = package_docker_backend.read_docker_state()
        self.assertEqual(len(st["containers"]), 1)

    def test_bluetooth_handles_nan_rssi_and_bool_battery(self):
        objects = {
            "/org/bluez/hci0": {"org.bluez.Adapter1": {"Alias": "Host", "Powered": True}},
            "/org/bluez/hci0/dev_1": {
                "org.bluez.Device1": {"Adapter": "/org/bluez/hci0", "Alias": "Buds", "RSSI": float("nan")},
                "org.bluez.Battery1": {"Percentage": True},
            },
            "/org/bluez/hci0/dev_2": {
                "org.bluez.Device1": {"Adapter": "/org/bluez/hci0", "Alias": "Mouse", "RSSI": -42},
                "org.bluez.Battery1": {"Percentage": 85},
            },
        }
        fake_res = MagicMock()
        fake_res.unpack.return_value = (objects,)
        fake_bus = MagicMock()
        fake_bus.call_sync.return_value = fake_res
        with patch.object(bluetooth_backend, "_bus", return_value=fake_bus):
            st = bluetooth_backend.read_state()
        self.assertEqual([d["name"] for d in st["devices"]], ["Mouse", "Buds"])
        self.assertEqual(st["devices"][0]["battery"], 85)
        self.assertIsNone(st["devices"][1]["battery"])

    def test_bluetooth_policy_write_creates_backup_and_preserves_mode(self):
        with tempfile.TemporaryDirectory(prefix="selandia-bt-") as td:
            conf = Path(td) / "main.conf"
            conf.write_text("[Policy]\nAutoEnable=true\n", encoding="utf-8")
            os.chmod(conf, 0o640)
            backup = bluetooth_policy.write_policy(False, path=conf)
            self.assertIsNotNone(backup)
            assert backup is not None
            self.assertTrue(Path(backup).is_file())
            self.assertIn("AutoEnable=false", conf.read_text(encoding="utf-8"))
            self.assertEqual(stat.S_IMODE(conf.stat().st_mode), 0o640)

    def test_reload_components_rejects_relative_config_dir(self):
        with tempfile.TemporaryDirectory(prefix="selandia-rc-") as td:
            rt = Path(td) / "selandia-eww-runtime.json"
            rt.write_text(json.dumps({
                "ready": True, "daemon_pid": os.getpid(), "config": "relative/path",
            }), encoding="utf-8")
            with patch.dict(os.environ, {"XDG_RUNTIME_DIR": td}):
                self.assertFalse(reload_components._hot_reload_eww(ROOT / "niri"))


class ConcurrencyAndMetricsTests(unittest.TestCase):
    def test_read_pool_rejects_invalid_limits_and_survives_throwing_valid_predicate(self):
        for bad in (True, float("nan"), float("inf"), 0, -1):
            with self.assertRaises(ValueError):
                background_tasks.ReadPool(idle_seconds=bad)  # type: ignore[arg-type]
        pool = background_tasks.ReadPool(workers=1, max_pending=2, idle_seconds=0.5)
        self.addCleanup(pool.close)
        started, release, done = threading.Event(), threading.Event(), threading.Event()
        self.addCleanup(release.set)
        pool.submit(lambda: (started.set(), release.wait(2)))
        self.assertTrue(started.wait(2))
        pool.submit(lambda: self.fail("should drop"), valid=lambda: (_ for _ in ()).throw(RuntimeError("boom")))
        pool.submit(done.set)
        release.set()
        self.assertTrue(done.wait(2))
        self.assertTrue(pool.wait_idle(timeout=2.0))

    def test_gpu_metrics_single_pass_parse_fdinfo(self):
        text = (
            "pos:\t0\n"
            "drm-driver:\txe\n"
            "drm-client-id:\t7\n"
            "drm-pdev:\t0000:03:00.0\n"
            "drm-engine-render:\t500 ns\n"
            "drm-engine-capacity-render:\t1\n"
            "drm-engine-bad:\t100 ns\n"
            "drm-engine-capacity-bad:\t0\n"
            "drm-cycles-rcs:\t10\n"
            "drm-total-cycles-rcs:\t100\n"
            "drm-resident-vram0:\t4 MiB\n"
            "drm-shared-gtt:\t2 KiB\n"
        )
        parsed = gpu_metrics.parse_fdinfo(text)
        self.assertIsNotNone(parsed)
        assert parsed is not None
        self.assertEqual(parsed["engines"]["render"], ("time", 500, None))
        self.assertEqual(parsed["engines"]["rcs"], ("cycles", 10, 100))
        self.assertNotIn("bad", parsed["engines"])
        self.assertEqual(parsed["memory"]["resident"]["vram0"], 4 * 1024 * 1024)
        self.assertEqual(parsed["memory"]["shared"]["gtt"], 2048)

    def test_process_sampler_and_signal_validation(self):
        sampler = process_backend.ProcessSampler()
        self.assertEqual(sampler.sample(limit=0), [])
        with self.assertRaises(ValueError):
            sampler.sample(limit=True)  # type: ignore[arg-type]
        with self.assertRaises(PermissionError):
            process_backend.signal_process(True)  # type: ignore[arg-type]
        with self.assertRaises(ValueError):
            process_backend.signal_process(999999, starttime=True)  # type: ignore[arg-type]

    def test_installed_pacman_packages_cache_isolation_and_invalidation(self):
        with tempfile.TemporaryDirectory(prefix="selandia-pacdb-") as td:
            db = Path(td)
            (db / "alpha-1.0-1").mkdir()
            first = software_deps.installed_pacman_packages(db_path=db)
            self.assertEqual(first, {"alpha"})
            first.add("poison")
            second = software_deps.installed_pacman_packages(db_path=db)
            self.assertEqual(second, {"alpha"})
            # Advance mtime_ns explicitly so coarse filesystem clocks never mask updates.
            (db / "beta-2.1-3").mkdir()
            st = db.stat()
            os.utime(db, ns=(st.st_atime_ns, st.st_mtime_ns + 1_000_000))
            third = software_deps.installed_pacman_packages(db_path=db)
            self.assertEqual(third, {"alpha", "beta"})

    def test_multilib_enabled_honors_custom_pacman_conf_path(self):
        with tempfile.TemporaryDirectory(prefix="selandia-ml-") as td:
            disabled = Path(td) / "disabled.conf"
            disabled.write_text("#[multilib]\n[core]\n", encoding="utf-8")
            enabled = Path(td) / "enabled.conf"
            enabled.write_text("[core]\n[multilib]\nInclude = /etc/pacman.d/mirrorlist\n", encoding="utf-8")
            with patch.object(software_deps.subprocess, "run", side_effect=AssertionError("should not invoke pacman-conf")):
                self.assertFalse(software_deps.multilib_enabled(pacman_conf=disabled))
                self.assertTrue(software_deps.multilib_enabled(pacman_conf=enabled))

    def test_metrics_sampler_concurrent_reads_thread_safe(self):
        sampler = metrics.MetricsSampler(detailed=False, enable_nvidia=False)
        sampler.prime()
        errors: list[BaseException] = []

        def _worker() -> None:
            try:
                for _ in range(5):
                    sampler.sample()
                    sampler.inventory_sample()
            except BaseException as exc:
                errors.append(exc)

        threads = [threading.Thread(target=_worker) for _ in range(3)]
        for t in threads:
            t.start()
        for t in threads:
            t.join(timeout=10.0)
        self.assertEqual(errors, [])

    def test_system_info_handles_localtime_symlink_loop(self):
        with tempfile.TemporaryDirectory(prefix="selandia-tz-") as td:
            root = Path(td)
            proc, sysfs, etc, var = root / "proc", root / "sys", root / "etc", root / "var"
            for d in (proc, sysfs, etc, var):
                d.mkdir()
            (etc / "localtime").symlink_to(etc / "localtime")
            rows, _displays = system_info.collect(proc=proc, sys=sysfs, etc=etc, var=var, environment={"LANG": "en_US.UTF-8"}, desktop={})
            self.assertTrue(len(rows) > 0)

    def test_gaming_backend_records_mangohud_strip_oserror(self):
        with tempfile.TemporaryDirectory(prefix="selandia-gm-") as td:
            cfg = Path(td)
            mh = cfg / "MangoHud/MangoHud.conf"
            mh.parent.mkdir(parents=True)
            mh.write_text(f"{gaming_backend.MANGOHUD_MANAGED_PREFIX}\nfps_limit=60\n", encoding="utf-8")
            with patch.dict(os.environ, {"XDG_CONFIG_HOME": str(cfg)}), \
                 patch.object(gaming_backend, "_atomic_write", side_effect=OSError("read-only")):
                res = gaming_backend.clean_legacy_global_overrides(touch_systemd=False)
            self.assertFalse(res["stripped_mangohud_timing"])
            self.assertTrue(any("read-only" in e for e in res["errors"]))


class NativeAndShellHardeningTests(unittest.TestCase):
    def test_pointer_probe_rejects_bad_coords_and_sixth_arg(self):
        scanner = shutil.which("wayland-scanner")
        gcc = shutil.which("gcc")
        xml = ROOT / "tools/protocols/wlr-virtual-pointer.xml"
        if not (scanner and gcc and xml.is_file()):
            self.skipTest("wayland-scanner or gcc unavailable")
        with tempfile.TemporaryDirectory(prefix="selandia-ptr-") as td:
            tmp = Path(td)
            hdr = tmp / "wlr-virtual-pointer-client.h"
            proto = tmp / "wlr-virtual-pointer-protocol.c"
            binary = tmp / "pointer-probe"
            subprocess.run([scanner, "client-header", str(xml), str(hdr)], check=True, timeout=10)
            subprocess.run([scanner, "private-code", str(xml), str(proto)], check=True, timeout=10)
            subprocess.run(
                [gcc, "-Wall", "-Wextra", "-Wpedantic", "-I", str(tmp),
                 str(ROOT / "tools/pointer_probe.c"), str(proto), "-lwayland-client", "-o", str(binary)],
                check=True, timeout=15,
            )
            env = {**os.environ, "SELANDIA_PRIVATE_PROBE": "1", "XDG_STATE_HOME": f"{td}/selandia-smoke-test"}
            for bad_args in (
                ["abc", "0", "100", "100"],
                ["0", "99999999999999", "100", "100"],
                ["-1", "0", "100", "100"],
                ["+1", "0", "100", "100"],
                ["10", "10", "100", "100", "not-click"],
            ):
                res = subprocess.run([str(binary), *bad_args], env=env, capture_output=True, text=True, timeout=5)
                self.assertEqual(res.returncode, 2, f"Expected exit 2 for {bad_args}, got {res.returncode}")

    def test_control_sh_deduplicates_required_aur_and_rejects_symlink_state(self):
        with tempfile.TemporaryDirectory(prefix="selandia-ctrl-") as td:
            root = Path(td)
            project = root / "project"
            project.mkdir()
            for name in ("control.sh", "check.sh", "install.sh"):
                shutil.copy2(ROOT / name, project / name)
            (project / "tools").mkdir()
            (project / "tools/deploy.py").write_text("import sys\n", encoding="utf-8")
            (project / "packages.txt").write_text(
                "# required aur eww\n# required aur eww\nniri\n",
                encoding="utf-8",
            )
            fake_bin = root / "bin"
            fake_bin.mkdir()
            fake_pacman = fake_bin / "pacman"
            fake_pacman.write_text("#!/usr/bin/env bash\n[[ \"$2\" == niri ]] && exit 0\nexit 1\n", encoding="utf-8")
            os.chmod(fake_pacman, 0o755)
            env = {
                "PATH": f"{fake_bin}:/usr/bin:/bin",
                "HOME": str(root / "home"),
                "XDG_CONFIG_HOME": str(root / "cfg"),
                "XDG_STATE_HOME": str(root / "state"),
                "LC_ALL": "C.UTF-8",
            }
            res = subprocess.run(
                ["bash", str(project / "control.sh"), "install", "--dry-run"],
                env=env, capture_output=True, text=True, timeout=10,
            )
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertIn("Missing required AUR packages: eww\n", res.stdout)
            self.assertNotIn("eww eww", res.stdout)

            # Reject symlinked selandia-niri state directory on mutating action.
            state_dir = root / "state"
            state_dir.mkdir(parents=True)
            real_target = root / "real_state"
            real_target.mkdir()
            (state_dir / "selandia-niri").symlink_to(real_target)
            res_sym = subprocess.run(
                ["bash", str(project / "control.sh"), "install", "--no-packages"],
                env=env, capture_output=True, text=True, timeout=10,
            )
            self.assertNotEqual(res_sym.returncode, 0)
            self.assertIn("symbolic link", res_sym.stderr.lower())


if __name__ == "__main__":
    unittest.main()
