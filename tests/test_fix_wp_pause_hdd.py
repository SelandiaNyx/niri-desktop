"""Regression tests for Bug 1 (wallpaper pause vs Game Mode) and Imp 2 (fstab/automount HDD support)."""
from __future__ import annotations

import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "niri/shell"))

import i18n
import performance_backend as pb
import polkit_helper
import storage_backend as sb
import wallpaper
import wallpaper_playlist as wp_policy
import wallpaper_remote

_HOST_HDD_FSTAB_SAMPLE = """\
# Static information about the filesystems.
UUID=40e2d4d1-da38-4bc0-87e3-bce0c069d406\t/                     \tbtrfs\trw,noatime,compress=zstd:3,discard=async,subvol=/@          \t0 0
UUID=40e2d4d1-da38-4bc0-87e3-bce0c069d406\t/home                 \tbtrfs\trw,noatime,compress=zstd:3,discard=async,subvol=/@home      \t0 0
UUID=5736540e-0bdb-486f-979b-09e19afedd66\t/mnt/games            \tbtrfs\trw,noatime,compress=zstd:1,discard=async,nofail,x-systemd.device-timeout=5s\t0 0

# /dev/sda1 — Seagate SkyHawk 4TB HDD (Cold Media Archive & Backups)
UUID=62ef0075-4688-44d9-872c-1a1425233051\t/mnt/hdd\tbtrfs\trw,noatime,compress=zstd:1,nofail,x-systemd.automount,x-systemd.device-timeout=5s,x-systemd.idle-timeout=300\t0 0
"""


def _collect_labels(widget) -> list[str]:
    import gi
    gi.require_version("Gtk", "3.0")
    from gi.repository import Gtk

    out: list[str] = []
    if isinstance(widget, Gtk.Label):
        txt = widget.get_text()
        if txt:
            out.append(txt)
    if isinstance(widget, Gtk.Container):
        for child in widget.get_children():
            out.extend(_collect_labels(child))
    return out


def _collect_buttons(widget) -> list:
    import gi
    gi.require_version("Gtk", "3.0")
    from gi.repository import Gtk

    out: list = []
    if isinstance(widget, Gtk.Button):
        out.append(widget)
    if isinstance(widget, Gtk.Container):
        for child in widget.get_children():
            out.extend(_collect_buttons(child))
    return out


class _DummyPanel:
    panel_width = 1200

    def __init__(self):
        self.jobs: list[tuple] = []
        self.switches: dict = {}

    def work(self, fn, done, failed, **_kw):
        self.jobs.append((fn, done, failed))

    def run_all(self):
        while self.jobs:
            fn, done, failed = self.jobs.pop(0)
            try:
                res = fn()
            except Exception as err:
                failed(err)
            else:
                done(res)

    def launch_external(self, _argv):
        return None


class WallpaperPauseStateMatrixTests(unittest.TestCase):
    """Full state matrix for manual vs automatic (Game Mode / Eco) wallpaper pause."""

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="selandia-wp-pause-")
        self.addCleanup(self._tmp.cleanup)
        root = Path(self._tmp.name)
        self.state_dir = root / "state"
        self.cache_dir = root / "cache"
        self.run_dir = root / "run"
        self.state_dir.mkdir()
        self.cache_dir.mkdir()
        self.run_dir.mkdir()
        self._env = patch.dict(
            os.environ,
            {
                "XDG_STATE_HOME": str(self.state_dir),
                "XDG_CACHE_HOME": str(self.cache_dir),
                "XDG_RUNTIME_DIR": str(self.run_dir),
                "SELANDIA_PERF_DRY_RUN": "0",
            },
            clear=False,
        )
        self._env.start()
        self.addCleanup(self._env.stop)
        self._reset_caches()
        self.applied_pause: list[bool] = []

    def _reset_caches(self):
        with wallpaper._SETTINGS_CACHE_LOCK:
            wallpaper._SETTINGS_CACHE.clear()
        with pb._SAVED_CACHE_LOCK:
            pb._SAVED_CACHE = None

    def _handoff(self, settings: dict):
        self.applied_pause.append(bool(settings.get("paused", False)))

    def _dispatch_remote(self, command: str, *, timeout: float = 50.0, **values):
        _ = timeout
        if command == "set_paused":
            return wallpaper.set_paused(**values, handoff=self._handoff)
        if command == "toggle_paused":
            return wallpaper.toggle_paused(handoff=self._handoff)
        if command in ("pause_status", "status"):
            return wallpaper.pause_status(wallpaper.load_settings())
        raise AssertionError(f"Unexpected IPC command: {command}")

    def _enter_exit_ctx(self):
        return (
            patch.object(wallpaper_remote, "request", side_effect=self._dispatch_remote),
            patch.object(pb.shutil, "which", return_value=None),
            patch.object(pb, "_apply_niri_vrr", return_value=(False, [])),
            patch.object(pb, "_apply_pipewire_quantum", return_value=False),
            patch.object(pb, "_apply_gaming_dnd", return_value=(False, False)),
        )

    def test_1_manual_pause_preserved_across_gamemode_toggle(self):
        p1, p2, p3, p4, p5 = self._enter_exit_ctx()
        with p1, p2, p3, p4, p5:
            pb.set_auto_policy(gaming_pause_wallpaper=True)
            self.assertTrue(wallpaper.set_paused(True))
            st_before = wallpaper.pause_status()
            self.assertTrue(st_before["paused"])
            self.assertTrue(st_before["manual_paused"])
            self.assertEqual(st_before["auto_pause_reasons"], [])

            st_g = pb.set_mode("gaming")
            self.assertTrue(st_g["auto_wallpaper_paused"])
            self.assertEqual(st_g["auto_wallpaper_pause_reason"], "gamemode")
            wp_g = wallpaper.pause_status()
            self.assertTrue(wp_g["paused"])
            self.assertTrue(wp_g["manual_paused"])
            self.assertEqual(wp_g["auto_pause_reasons"], ["gamemode"])

            st_b = pb.set_mode("balanced")
            self.assertFalse(st_b["auto_wallpaper_paused"])
            self.assertEqual(st_b["auto_wallpaper_pause_reason"], "")
            self.assertIn("wallpaper:kept-paused", st_b["subsystems_applied"])
            self.assertNotIn("wallpaper:resumed", st_b["subsystems_applied"])
            wp_b = wallpaper.pause_status()
            self.assertTrue(wp_b["paused"])
            self.assertTrue(wp_b["manual_paused"])
            self.assertEqual(wp_b["auto_pause_reasons"], [])
            # Renderer never received an unpause!
            self.assertNotIn(False, self.applied_pause)

    def test_2_playing_pauses_in_gamemode_and_resumes_on_exit(self):
        p1, p2, p3, p4, p5 = self._enter_exit_ctx()
        with p1, p2, p3, p4, p5:
            pb.set_auto_policy(gaming_pause_wallpaper=True)
            self.assertFalse(wallpaper.load_settings()["paused"])

            st_g = pb.set_mode("gaming")
            self.assertIn("wallpaper:paused", st_g["subsystems_applied"])
            wp_g = wallpaper.pause_status()
            self.assertTrue(wp_g["paused"])
            self.assertFalse(wp_g["manual_paused"])
            self.assertEqual(wp_g["auto_pause_reasons"], ["gamemode"])
            self.assertEqual(wp_g["reason"], "gamemode")

            st_b = pb.set_mode("balanced")
            self.assertIn("wallpaper:resumed", st_b["subsystems_applied"])
            wp_b = wallpaper.pause_status()
            self.assertFalse(wp_b["paused"])
            self.assertFalse(wp_b["manual_paused"])
            self.assertEqual(wp_b["auto_pause_reasons"], [])

    def test_3_playing_enter_gamemode_manual_resume_stays_playing_on_exit(self):
        p1, p2, p3, p4, p5 = self._enter_exit_ctx()
        with p1, p2, p3, p4, p5:
            pb.set_auto_policy(gaming_pause_wallpaper=True)
            pb.set_mode("gaming")
            self.assertTrue(wallpaper.load_settings()["paused"])

            # User manually clicks Resume during Game Mode
            self.assertFalse(wallpaper.set_paused(False))
            wp_mid = wallpaper.pause_status()
            self.assertFalse(wp_mid["paused"])
            self.assertFalse(wp_mid["manual_paused"])
            self.assertEqual(wp_mid["auto_pause_reasons"], [])

            # Duplicate set_mode("gaming") inside the same session does not re-pause over user resume
            pb.set_mode("gaming")
            self.assertFalse(wallpaper.load_settings()["paused"])

            # Exit Game Mode -> stays playing
            pb.set_mode("balanced")
            wp_end = wallpaper.pause_status()
            self.assertFalse(wp_end["paused"])
            self.assertFalse(wp_end["manual_paused"])
            self.assertEqual(wp_end["auto_pause_reasons"], [])

    def test_4_playing_enter_gamemode_explicit_manual_pause_stays_paused_on_exit(self):
        p1, p2, p3, p4, p5 = self._enter_exit_ctx()
        with p1, p2, p3, p4, p5:
            pb.set_auto_policy(gaming_pause_wallpaper=True)
            pb.set_mode("gaming")
            self.assertEqual(wallpaper.pause_status()["auto_pause_reasons"], ["gamemode"])

            # User explicitly invokes manual pause while inside Game Mode
            self.assertTrue(wallpaper.set_paused(True))
            wp_mid = wallpaper.pause_status()
            self.assertTrue(wp_mid["manual_paused"])
            self.assertEqual(wp_mid["auto_pause_reasons"], ["gamemode"])

            # Exiting Game Mode removes "gamemode" but keeps manual pause!
            st_b = pb.set_mode("balanced")
            self.assertIn("wallpaper:kept-paused", st_b["subsystems_applied"])
            wp_end = wallpaper.pause_status()
            self.assertTrue(wp_end["paused"])
            self.assertTrue(wp_end["manual_paused"])
            self.assertEqual(wp_end["auto_pause_reasons"], [])
            self.assertNotIn(False, self.applied_pause)

    def test_5_manual_pause_enter_gamemode_manual_resume_stays_playing_on_exit(self):
        p1, p2, p3, p4, p5 = self._enter_exit_ctx()
        with p1, p2, p3, p4, p5:
            pb.set_auto_policy(gaming_pause_wallpaper=True)
            wallpaper.set_paused(True)
            pb.set_mode("gaming")

            # User manually resumes during Game Mode -> clears BOTH manual & gamemode reasons
            self.assertFalse(wallpaper.set_paused(False))
            self.assertFalse(wallpaper.pause_status()["manual_paused"])
            self.assertEqual(wallpaper.pause_status()["auto_pause_reasons"], [])

            pb.set_mode("balanced")
            wp_end = wallpaper.pause_status()
            self.assertFalse(wp_end["paused"])
            self.assertFalse(wp_end["manual_paused"])
            self.assertEqual(wp_end["auto_pause_reasons"], [])

    def test_6_daemon_restart_and_legacy_file_preserve_manual_pause(self):
        p1, p2, p3, p4, p5 = self._enter_exit_ctx()
        with p1, p2, p3, p4, p5:
            pb.set_auto_policy(gaming_pause_wallpaper=True)
            wallpaper.set_paused(True)
            pb.set_mode("gaming")

            # Simulate full daemon restart by dropping all in-memory caches
            self._reset_caches()
            reloaded = wallpaper.load_settings()
            self.assertTrue(reloaded["paused"])
            self.assertTrue(reloaded["manual_paused"])
            self.assertEqual(reloaded["auto_pause_reasons"], ["gamemode"])

            pb.set_mode("balanced")
            self._reset_caches()
            after = wallpaper.load_settings()
            self.assertTrue(after["paused"])
            self.assertTrue(after["manual_paused"])
            self.assertEqual(after["auto_pause_reasons"], [])

        # Legacy wallpaper.json with only {"paused": true} migrates safely to manual_paused=True
        legacy_file = wallpaper.state_dir() / "wallpaper.json"
        legacy_file.write_text('{"paused": true}\n', encoding="utf-8")
        self._reset_caches()
        migrated = wallpaper.load_settings()
        self.assertTrue(migrated["paused"])
        self.assertTrue(migrated["manual_paused"])
        self.assertEqual(migrated["auto_pause_reasons"], [])

        # Transition journal prepared before crash rolls back preserving manual_paused
        tx = wallpaper.state_dir() / "wallpaper-transition.json"
        before_doc = {**migrated}
        after_doc = {**migrated, "paused": False, "manual_paused": False, "auto_pause_reasons": []}
        tx.write_text(
            json.dumps({"version": 1, "phase": "prepared", "before": before_doc, "after": after_doc}),
            encoding="utf-8",
        )
        wallpaper.save_settings(after_doc)
        wallpaper.recover_transition(quarantine=True)
        self._reset_caches()
        recovered = wallpaper.load_settings()
        self.assertTrue(recovered["paused"])
        self.assertTrue(recovered["manual_paused"])

    def test_eco_mode_transition_and_mid_mode_policy_toggle(self):
        p1, p2, p3, p4, p5 = self._enter_exit_ctx()
        with p1, p2, p3, p4, p5:
            pb.set_auto_policy(gaming_pause_wallpaper=True)
            pb.set_mode("gaming")
            self.assertEqual(wallpaper.pause_status()["auto_pause_reasons"], ["gamemode"])

            # Switching gaming -> eco hands off lease without unpause flicker!
            self.applied_pause.clear()
            st_eco = pb.set_mode("eco")
            self.assertEqual(st_eco["auto_wallpaper_pause_reason"], "eco")
            self.assertEqual(wallpaper.pause_status()["auto_pause_reasons"], ["eco"])
            self.assertNotIn(False, self.applied_pause)

            # Turning off gaming_pause_wallpaper mid-eco releases eco pause & resumes
            st_off = pb.set_auto_policy(gaming_pause_wallpaper=False)
            self.assertFalse(st_off["auto_wallpaper_paused"])
            self.assertEqual(st_off["auto_wallpaper_pause_reason"], "")
            self.assertFalse(wallpaper.pause_status()["paused"])

            # Turning it back ON mid-eco with manual pause active keeps manual pause intact
            wallpaper.set_paused(True)
            st_on = pb.set_auto_policy(gaming_pause_wallpaper=True)
            self.assertTrue(st_on["auto_wallpaper_paused"])
            self.assertEqual(wallpaper.pause_status()["auto_pause_reasons"], ["eco"])
            self.assertTrue(wallpaper.pause_status()["manual_paused"])

            # Turning it OFF again mid-eco keeps wallpaper paused because manual_paused=True
            st_off2 = pb.set_auto_policy(gaming_pause_wallpaper=False)
            self.assertFalse(st_off2["auto_wallpaper_paused"])
            self.assertIn("wallpaper:kept-paused", st_off2["subsystems_applied"])
            self.assertTrue(wallpaper.pause_status()["paused"])
            self.assertTrue(wallpaper.pause_status()["manual_paused"])

    def test_real_unix_socket_ipc_toggle_status_and_validation(self):
        server = wallpaper_remote.Server()
        self.addCleanup(server.close)
        import threading

        def _serve_once(expected: int):
            def dispatch(cmd, vals):
                if cmd in ("pause_status", "status"):
                    return wallpaper.pause_status(wallpaper.load_settings())
                if cmd == "set_paused":
                    return wallpaper.set_paused(**vals, handoff=self._handoff)
                if cmd == "toggle_paused":
                    return wallpaper.toggle_paused(handoff=self._handoff)
                raise ValueError("unknown")

            handled = 0
            while handled < expected:
                if server.poll(dispatch):
                    handled += 1

        t = threading.Thread(target=_serve_once, args=(5,), daemon=True)
        t.start()
        try:
            self.assertTrue(wallpaper.set_auto_paused("battery", True))
            st1 = wallpaper.pause_status(remote=True)
            self.assertEqual(st1, {
                "paused": True,
                "manual_paused": False,
                "auto_pause_reasons": ["battery"],
                "auto_paused": True,
                "reason": "battery",
            })
            # toggle_paused while auto-paused resumes & clears auto reasons
            self.assertFalse(wallpaper.toggle_paused())
            # toggle_paused while playing sets manual pause
            self.assertTrue(wallpaper.toggle_paused())
            st2 = wallpaper.pause_status(remote=True)
            self.assertTrue(st2["manual_paused"])
            self.assertEqual(st2["reason"], "manual")
        finally:
            t.join(timeout=3.0)
        self.assertFalse(t.is_alive())

        # Schedule blocks rotation when auto-paused too
        sched = wp_policy.Schedule(0)
        pl = wp_policy.validate(
            {**wp_policy.DEFAULTS, "enabled": True, "minutes": 1,
             "items": [{"path": "/a", "mode": "live"}, {"path": "/b", "mode": "live"}]},
            Path,
        )
        self.assertFalse(sched.due({**wallpaper.load_settings(), "playlist": pl}, 120))

        # Validation rejects invalid source / reason tokens
        with self.assertRaises(ValueError):
            wallpaper.set_paused(True, source="invalid", handoff=self._handoff)
        with self.assertRaises(ValueError):
            wallpaper.set_paused(True, source="auto", reason="bad reason!", handoff=self._handoff)
        with self.assertRaises(ValueError):
            wallpaper.set_paused(True, source="manual", reason="gamemode", handoff=self._handoff)
        with self.assertRaises(ValueError):
            wallpaper.set_auto_paused("manual", True, handoff=self._handoff)


class StorageFstabAutomountTests(unittest.TestCase):
    """Tests for Imp 2: /etc/fstab parsing, systemd .automount probing, polkit helper, and UI."""

    def setUp(self):
        i18n.set_language("zh_CN")
        self.addCleanup(i18n.set_language, None)

    def test_timespan_and_systemd_unit_escaping(self):
        self.assertEqual(sb._parse_systemd_timespan_sec("300"), 300)
        self.assertEqual(sb._parse_systemd_timespan_sec("5min"), 300)
        self.assertEqual(sb._parse_systemd_timespan_sec("15s"), 15)
        self.assertEqual(sb._parse_systemd_timespan_sec("1min 30s"), 90)
        self.assertEqual(sb._parse_systemd_timespan_sec("2h"), 7200)
        self.assertEqual(sb._parse_systemd_timespan_sec("0"), 0)
        self.assertIsNone(sb._parse_systemd_timespan_sec("infinity"))
        self.assertIsNone(sb._parse_systemd_timespan_sec("not-a-time"))

        self.assertEqual(sb._systemd_unit_for_mountpoint("/mnt/hdd"), "mnt-hdd.automount")
        self.assertEqual(sb._systemd_unit_for_mountpoint("/mnt/hdd", "mount"), "mnt-hdd.mount")
        self.assertEqual(sb._systemd_unit_for_mountpoint("/mnt/my-data"), "mnt-my\\x2ddata.automount")
        self.assertEqual(sb._systemd_unit_for_mountpoint("/"), "-.automount")

    def test_parse_fstab_and_read_disks_matches_all_specs_without_triggering_automount(self):
        with tempfile.TemporaryDirectory(prefix="selandia-fstab-") as tmp:
            fstab = Path(tmp) / "fstab"
            fstab.write_text(
                _HOST_HDD_FSTAB_SAMPLE
                + "LABEL=Cold\\040Backup\t/mnt/Cold\\040Backup\text4\trw,noatime,nofail,x-systemd.automount\t0 2\n"
                + "PARTUUID=aaaa-bbbb\t/mnt/part\txfs\trw,noauto,nofail\t0 0\n"
                + "/dev/sdc1\t/mnt/bydev\text4\trw,nofail\t0 0\n",
                encoding="utf-8",
            )
            entries = sb.parse_fstab(fstab)
            self.assertEqual(len(entries), 7)
            hdd_entry = next(e for e in entries if e["mountpoint"] == "/mnt/hdd")
            self.assertEqual(hdd_entry["mount_mode"], "automount")
            self.assertEqual(hdd_entry["idle_timeout_sec"], 300)
            self.assertEqual(hdd_entry["device_timeout_sec"], 5)
            self.assertEqual(hdd_entry["automount_unit"], "mnt-hdd.automount")

            lsblk_payload = json.dumps({
                "blockdevices": [
                    {
                        "name": "sda", "path": "/dev/sda", "size": 4_000_787_030_016,
                        "type": "disk", "rota": True, "model": "ST4000VX007", "rm": False, "tran": "sata",
                        "children": [{
                            "name": "sda1", "path": "/dev/sda1", "size": 4_000_785_964_544,
                            "type": "part", "fstype": "btrfs", "mountpoints": [],
                            "label": "Data_HDD", "uuid": "62ef0075-4688-44d9-872c-1a1425233051",
                            "partuuid": "95f8bfc8-89af-464f-85ac-42769d6d9727", "rota": True,
                        }],
                    },
                    {
                        "name": "sdb", "path": "/dev/sdb", "size": 2_000_000_000,
                        "type": "disk", "rota": False, "model": "SSD", "rm": False, "tran": "nvme",
                        "children": [
                            {"name": "sdb1", "path": "/dev/sdb1", "size": 1_000_000_000,
                             "type": "part", "fstype": "btrfs", "mountpoints": [],
                             "uuid": "5736540E-0BDB-486F-979B-09E19AFEDD66", "rota": False},
                            {"name": "sdb2", "path": "/dev/sdb2", "size": 500_000_000,
                             "type": "part", "fstype": "ext4", "mountpoints": [],
                             "label": "Cold Backup", "rota": False},
                            {"name": "sdb3", "path": "/dev/sdb3", "size": 500_000_000,
                             "type": "part", "fstype": "xfs", "mountpoints": [],
                             "partuuid": "AAAA-BBBB", "rota": False},
                        ],
                    },
                    {
                        "name": "sdc", "path": "/dev/sdc", "size": 500_000_000,
                        "type": "disk", "rota": False, "model": "Dev", "rm": False, "tran": "sata",
                        "children": [
                            {"name": "sdc1", "path": "/dev/sdc1", "size": 500_000_000,
                             "type": "part", "fstype": "ext4", "mountpoints": []},
                        ],
                    },
                ],
            })
            am_states = {
                "mnt-hdd.automount": {
                    "Id": "mnt-hdd.automount",
                    "ActiveState": "active",
                    "SubState": "waiting",
                    "TimeoutIdleUSec": "5min",
                },
                "mnt-Cold\\x20Backup.automount": {
                    "Id": "mnt-Cold\\x20Backup.automount",
                    "ActiveState": "active",
                    "SubState": "waiting",
                    "TimeoutIdleUSec": "2min",
                },
            }
            touched_paths: list[str] = []
            orig_isdir = os.path.isdir

            def _spy_isdir(p):
                touched_paths.append(str(p))
                return orig_isdir(p)

            with patch.object(sb, "_capture", return_value=lsblk_payload) as cap, \
                 patch.object(sb.os.path, "isdir", side_effect=_spy_isdir):
                disks = sb.read_disks(fstab_path=fstab, _automount_states=am_states)

            # _capture called strictly once (for lsblk) to stay compat with existing mocks
            self.assertEqual(cap.call_count, 1)
            # NEVER stat/isdir unmounted automount path (would spin up sleeping HDD!)
            self.assertNotIn("/mnt/hdd", touched_paths)

            by_name = {p["name"]: p for d in disks for p in d["partitions"]}
            sda1 = by_name["sda1"]
            self.assertTrue(sda1["rotational"])
            self.assertEqual(sda1["mount_mode"], "automount")
            self.assertEqual(sda1["fstab_mountpoint"], "/mnt/hdd")
            self.assertTrue(sda1["automount_active"])
            self.assertEqual(sda1["automount_substate"], "waiting")
            self.assertEqual(sda1["idle_timeout_sec"], 300)
            self.assertIn("x-systemd.automount", sda1["fstab_options"])

            self.assertEqual(by_name["sdb1"]["mount_mode"], "boot")
            self.assertEqual(by_name["sdb1"]["fstab_mountpoint"], "/mnt/games")
            self.assertEqual(by_name["sdb2"]["mount_mode"], "automount")
            self.assertEqual(by_name["sdb2"]["fstab_mountpoint"], "/mnt/Cold Backup")
            self.assertEqual(by_name["sdb2"]["idle_timeout_sec"], 120)  # fallback from TimeoutIdleUSec
            self.assertEqual(by_name["sdb3"]["mount_mode"], "manual")  # noauto without automount
            self.assertEqual(by_name["sdc1"]["mount_mode"], "boot")
            self.assertEqual(by_name["sdc1"]["fstab_mountpoint"], "/mnt/bydev")

    def test_real_host_fstab_read_only_hdd_detection_and_findmnt_verify(self):
        host_fstab = Path("/etc/fstab")
        if not host_fstab.is_file():
            self.skipTest("/etc/fstab absent")
        entries = sb.parse_fstab(host_fstab)
        hdd = next((e for e in entries if e["mountpoint"] == "/mnt/hdd"), None)
        if hdd is None:
            self.skipTest("Host /etc/fstab has no /mnt/hdd entry")
        self.assertEqual(hdd["spec"], "UUID=62ef0075-4688-44d9-872c-1a1425233051")
        self.assertEqual(hdd["fstype"], "btrfs")
        if "x-systemd.automount" in hdd["options"]:
            self.assertEqual(hdd["mount_mode"], "automount")
            self.assertEqual(hdd["idle_timeout_sec"], 300)
            orig = host_fstab.read_text(encoding="utf-8")
            converted, meta = sb.render_fstab_mount_mode(
                orig,
                target_mode="boot",
                mountpoint="/mnt/hdd",
                uuid="62ef0075-4688-44d9-872c-1a1425233051",
                rotational=True,
            )
            self.assertTrue(meta["changed"])
            self.assertNotIn("x-systemd.automount", meta["new_options"])
            self.assertNotIn("x-systemd.idle-timeout=300", meta["new_options"])
            self.assertIn("x-systemd.device-timeout=15s", meta["new_options"])
            self.assertIn("compress=zstd:1", meta["new_options"])
            self.assertIn("nofail", meta["new_options"])
            polkit_helper.validate_fstab_content(converted, require_root=True)
            if shutil.which("findmnt"):
                with tempfile.NamedTemporaryFile("w", encoding="utf-8", suffix=".fstab") as tf:
                    tf.write(converted)
                    tf.flush()
                    self.assertTrue(polkit_helper.verify_fstab_file(tf.name))

    def test_render_fstab_mount_mode_roundtrip_timeouts_and_guards(self):
        # Automount -> Boot on rotational HDD bumps 5s timeout to 15s and preserves all other opts
        boot_txt, meta_boot = sb.render_fstab_mount_mode(
            _HOST_HDD_FSTAB_SAMPLE,
            target_mode="boot",
            mountpoint="/mnt/hdd",
            uuid="62ef0075-4688-44d9-872c-1a1425233051",
            rotational=True,
        )
        self.assertTrue(meta_boot["changed"])
        self.assertEqual(meta_boot["old_mode"], "automount")
        self.assertEqual(meta_boot["new_mode"], "boot")
        self.assertEqual(
            meta_boot["new_line"],
            "UUID=62ef0075-4688-44d9-872c-1a1425233051\t/mnt/hdd\tbtrfs\t"
            "rw,noatime,compress=zstd:1,nofail,x-systemd.device-timeout=15s\t0 0",
        )
        # Idempotent re-apply
        same_txt, meta_same = sb.render_fstab_mount_mode(
            boot_txt, target_mode="boot", mountpoint="/mnt/hdd", rotational=True,
        )
        self.assertFalse(meta_same["changed"])
        self.assertEqual(same_txt, boot_txt)

        # Boot -> Automount restores x-systemd.automount + idle-timeout=300 and keeps 15s HDD timeout
        am_txt, meta_am = sb.render_fstab_mount_mode(
            boot_txt, target_mode="automount", mountpoint="/mnt/hdd", rotational=True,
        )
        self.assertTrue(meta_am["changed"])
        self.assertEqual(
            meta_am["new_line"],
            "UUID=62ef0075-4688-44d9-872c-1a1425233051\t/mnt/hdd\tbtrfs\t"
            "rw,noatime,compress=zstd:1,nofail,x-systemd.automount,x-systemd.device-timeout=15s,x-systemd.idle-timeout=300\t0 0",
        )
        self.assertIn("# /dev/sda1 — Seagate SkyHawk 4TB HDD", am_txt)

        # SSD (/mnt/games) preserves existing 5s device-timeout without bumping
        _ssd_txt, meta_ssd = sb.render_fstab_mount_mode(
            _HOST_HDD_FSTAB_SAMPLE, target_mode="automount", mountpoint="/mnt/games", rotational=False,
        )
        self.assertIn("x-systemd.device-timeout=5s", meta_ssd["new_options"])

        # Protected system mountpoints strictly rejected
        for protected in ("/", "/home", "/boot", "/efi"):
            with self.assertRaises(ValueError):
                sb.render_fstab_mount_mode(_HOST_HDD_FSTAB_SAMPLE, target_mode="automount", mountpoint=protected)

        # Ambiguous multi-subvolume UUID without mountpoint rejected
        with self.assertRaises(ValueError):
            sb.render_fstab_mount_mode(
                _HOST_HDD_FSTAB_SAMPLE,
                target_mode="automount",
                uuid="40e2d4d1-da38-4bc0-87e3-bce0c069d406",
            )

    def test_polkit_write_fstab_validation_backup_findmnt_and_daemon_reload(self):
        # Generic write_system_config MUST still refuse /etc/fstab!
        self.assertNotIn("/etc/fstab", polkit_helper._ALLOWED_SYSTEM_CONFIGS)
        with self.assertRaises(ValueError):
            polkit_helper.write_system_config("/etc/fstab", _HOST_HDD_FSTAB_SAMPLE)

        with tempfile.TemporaryDirectory(prefix="selandia-pk-fstab-") as tmp:
            root = Path(tmp)
            fake_fstab = root / "fstab"
            fake_fstab.write_text(_HOST_HDD_FSTAB_SAMPLE, encoding="utf-8")
            fake_fstab.chmod(0o644)
            state_dir = root / "state"
            state_dir.mkdir()

            new_text, _meta = sb.render_fstab_mount_mode(
                _HOST_HDD_FSTAB_SAMPLE, target_mode="boot", mountpoint="/mnt/hdd", rotational=True,
            )

            calls: list[list[str]] = []

            def _fake_priv(argv, **_kw):
                calls.append(list(argv))
                if argv[0] == "install":
                    # Execute real unprivileged install (without -o/-g root) into temp dir!
                    src, dst = argv[-2], argv[-1]
                    subprocess.run(
                        ["install", "-b", "-S", ".bak", "-m", "0644", "-T", "--", src, dst],
                        check=True,
                    )
                return ""

            with patch.dict(os.environ, {"XDG_STATE_HOME": str(state_dir)}, clear=False), \
                 patch.object(polkit_helper, "_FSTAB_PATH", str(fake_fstab)), \
                 patch.object(polkit_helper, "verify_fstab_file", return_value=True) as m_ver, \
                 patch.object(polkit_helper, "run_privileged", side_effect=_fake_priv):
                res = sb.set_fstab_mount_mode("boot", mountpoint="/mnt/hdd", rotational=True)

            self.assertEqual(m_ver.call_count, 1)
            self.assertEqual(len(calls), 2)
            self.assertEqual(calls[0][:6], ["install", "-b", "-S", ".bak", "-m", "0644"])
            self.assertEqual(calls[1], ["systemctl", "daemon-reload"])
            self.assertEqual(fake_fstab.read_text(encoding="utf-8"), new_text)
            self.assertEqual(Path(f"{fake_fstab}.bak").read_text(encoding="utf-8"), _HOST_HDD_FSTAB_SAMPLE)
            self.assertTrue(Path(res["user_backup"]).is_file())
            self.assertEqual(stat.S_IMODE(Path(res["user_backup"]).stat().st_mode), 0o600)

            # Reject missing root (/) entry when original has /
            calls.clear()
            no_root = "UUID=62ef0075-4688-44d9-872c-1a1425233051\t/mnt/hdd\tbtrfs\trw,nofail\t0 0\n"
            with patch.object(polkit_helper, "_FSTAB_PATH", str(fake_fstab)), \
                 patch.object(polkit_helper, "run_privileged", side_effect=_fake_priv):
                with self.assertRaises(ValueError):
                    polkit_helper.write_fstab(no_root, verify_findmnt=False)
            self.assertEqual(calls, [])

            # Reject bad syntax, CRLF, NUL, duplicate mountpoints, symlink fstab, symlink .bak
            for bad in (
                "only_two fields\n",
                "UUID=a / btrfs rw 0 9\n",
                "UUID=a / btrfs rw,,nofail 0 0\n",
                "UUID=a / btrfs rw 0 0\r\n",
                "UUID=a / btrfs rw\x00 0 0\n",
                "UUID=a / btrfs rw 0 0\nUUID=b / btrfs rw 0 0\n",
            ):
                with self.assertRaises(ValueError):
                    polkit_helper.validate_fstab_content(bad)

            link_fstab = root / "link-fstab"
            link_fstab.symlink_to(fake_fstab)
            with patch.object(polkit_helper, "_FSTAB_PATH", str(link_fstab)):
                with self.assertRaises(ValueError):
                    polkit_helper.write_fstab(new_text, verify_findmnt=False)

            Path(f"{fake_fstab}.bak").unlink()
            Path(f"{fake_fstab}.bak").symlink_to(root / "outside")
            with patch.object(polkit_helper, "_FSTAB_PATH", str(fake_fstab)):
                with self.assertRaises(ValueError):
                    polkit_helper.write_fstab(new_text, verify_findmnt=False)

    def test_findmnt_verify_failure_blocks_pkexec(self):
        with tempfile.TemporaryDirectory(prefix="selandia-fv-") as tmp:
            fake_fstab = Path(tmp) / "fstab"
            fake_fstab.write_text(_HOST_HDD_FSTAB_SAMPLE, encoding="utf-8")
            calls: list = []
            with patch.object(polkit_helper, "_FSTAB_PATH", str(fake_fstab)), \
                 patch.object(polkit_helper, "_resolve_trusted_binary", return_value="/usr/bin/findmnt"), \
                 patch.object(
                     polkit_helper.subprocess, "run",
                     return_value=subprocess.CompletedProcess(["findmnt"], 1, "", "1 parse error\n"),
                 ), \
                 patch.object(polkit_helper, "run_privileged", side_effect=lambda a, **k: calls.append(a)):
                with self.assertRaises(ValueError):
                    polkit_helper.write_fstab(_HOST_HDD_FSTAB_SAMPLE)
            self.assertEqual(calls, [])

    def test_wake_or_mount_partition_wakes_automount_and_falls_back_gracefully(self):
        with tempfile.TemporaryDirectory(prefix="selandia-wake-") as tmp:
            mounts = Path(tmp) / "mounts"
            mounts.write_text("systemd-1 /mnt/hdd autofs rw 0 0\n/dev/sda1 /mnt/hdd btrfs rw 0 0\n", encoding="utf-8")
            with patch.object(sb.shutil, "which", side_effect=lambda c: f"/usr/bin/{c}" if c == "stat" else None), \
                 patch.object(sb.subprocess, "run", return_value=subprocess.CompletedProcess(["stat"], 0, "", "")) as srun:
                out = sb.wake_or_mount_partition(
                    "/dev/sda1",
                    fstab_mountpoint="/mnt/hdd",
                    mount_mode="automount",
                    automount_active=True,
                    mounts_path=mounts,
                )
            self.assertEqual(srun.call_count, 1)
            self.assertIn("/mnt/hdd", out)

    def test_storage_page_renders_automount_and_boot_badges_in_zh_and_en(self):
        import panel_storage

        payload = {
            "disks": [{
                "name": "sda", "path": "/dev/sda", "model": "ST4000VX007",
                "size": 4_000_787_030_016, "tran": "SATA", "removable": False, "rotational": True,
                "partitions": [
                    {
                        "name": "sda1", "path": "/dev/sda1", "size": 4_000_785_964_544,
                        "fstype": "btrfs", "mountpoint": "", "mountpoints": [], "label": "Data_HDD",
                        "uuid": "62ef0075-4688-44d9-872c-1a1425233051", "rotational": True,
                        "used": None, "total": None, "percent": None, "removable": False,
                        "fstab_mountpoint": "/mnt/hdd", "mount_mode": "automount",
                        "fstab_options": ["rw", "noatime", "compress=zstd:1", "nofail", "x-systemd.automount",
                                          "x-systemd.device-timeout=5s", "x-systemd.idle-timeout=300"],
                        "automount_unit": "mnt-hdd.automount", "automount_active": True,
                        "automount_substate": "waiting", "idle_timeout_sec": 300,
                    },
                    {
                        "name": "nvme3n1p1", "path": "/dev/nvme3n1p1", "size": 1_000_000_000_000,
                        "fstype": "btrfs", "mountpoint": "/mnt/games", "mountpoints": ["/mnt/games"],
                        "label": "Games_SSD", "uuid": "5736540e-0bdb-486f-979b-09e19afedd66",
                        "rotational": False, "used": 400_000_000_000, "total": 1_000_000_000_000,
                        "percent": 40.0, "removable": False,
                        "fstab_mountpoint": "/mnt/games", "mount_mode": "boot",
                        "fstab_options": ["rw", "noatime", "compress=zstd:1", "nofail"],
                        "automount_unit": "", "automount_active": False,
                        "automount_substate": "", "idle_timeout_sec": None,
                    },
                ],
            }],
            "usb": [], "pci": [], "printers": {"available": False}, "trim": {},
            "udisks_available": True, "polkit_available": True,
        }

        # zh_CN check
        i18n.set_language("zh_CN")
        panel = _DummyPanel()
        page = panel_storage.StoragePage(panel)
        self.addCleanup(page.destroy)
        page._done(payload)
        labels_zh = "\n".join(_collect_labels(page.disks_box))
        self.assertIn("按需自动挂载（空闲 300s 卸载）", labels_zh)
        self.assertIn("开机常驻挂载", labels_zh)
        self.assertNotIn("未挂载", labels_zh)
        btns_zh = [b.get_label() for b in _collect_buttons(page.disks_box)]
        self.assertEqual(btns_zh, ["立即唤醒挂载", "改为开机常驻", "卸载", "改为按需挂载"])

        # Snapshot memoization stays intact
        before_children = page.disks_box.get_children()
        page._done(payload)
        self.assertEqual(page.disks_box.get_children(), before_children)

        # Confirmed toggle calls backend.set_fstab_mount_mode and preserves notice across refresh
        with patch.object(sb, "set_fstab_mount_mode", return_value={"changed": True}) as m_set, \
             patch.object(sb, "read_state", return_value=payload):
            page._toggle_fstab_mode(payload["disks"][0]["partitions"][0], "boot", confirmed=True)
            panel.run_all()
        m_set.assert_called_once()
        self.assertEqual(m_set.call_args.args, ("boot",))
        self.assertTrue(m_set.call_args.kwargs["rotational"])
        self.assertIn("开机常驻挂载", page.notice.get_text())

        # en_US check
        i18n.set_language("en_US")
        page_en = panel_storage.StoragePage(_DummyPanel())
        self.addCleanup(page_en.destroy)
        page_en._done(payload)
        labels_en = "\n".join(_collect_labels(page_en.disks_box))
        self.assertIn("On-demand automount (300s idle)", labels_en)
        self.assertIn("Mount at boot", labels_en)
        btns_en = [b.get_label() for b in _collect_buttons(page_en.disks_box)]
        self.assertEqual(btns_en, ["Mount now", "Switch to boot mount", "Unmount", "Switch to on-demand"])


class TestGamingMuteWallpaperSwitch(unittest.TestCase):
    def test_capability_live_probe_and_immediate_unmute(self) -> None:
        import capability_registry
        import live_probe
        import performance_backend as pb
        import system_tweaks_backend as tweaks

        cap = capability_registry.CAPABILITIES.get("perf.gaming_mute_wallpaper")
        self.assertIsNotNone(cap)
        self.assertTrue(cap.wired)
        self.assertTrue(cap.default)

        with tempfile.TemporaryDirectory() as tmp:
            env = {
                "XDG_STATE_HOME": tmp,
                "XDG_CONFIG_HOME": tmp,
                "XDG_CACHE_HOME": tmp,
            }
            with patch.dict(os.environ, env, clear=False), \
                 patch.object(pb, "_apply_wallpaper_game_mute", return_value=True) as m_mute, \
                 patch.object(tweaks, "notify_bar_prefs_changed"):
                # Default True
                lv_init = live_probe.probe_live_value("perf.gaming_mute_wallpaper", mirror=False)
                self.assertTrue(lv_init.value)

                # Disabling immediately releases game mute
                ok, _ = capability_registry.apply_value("perf.gaming_mute_wallpaper", False)
                self.assertTrue(ok)
                m_mute.assert_called_once_with(False)
                self.assertFalse(pb.read_state()["gaming_mute_wallpaper"])
                lv_off = live_probe.probe_live_value("perf.gaming_mute_wallpaper", mirror=False)
                self.assertFalse(lv_off.value)

                # Re-enabling persists True without forcing an immediate mute outside a game
                m_mute.reset_mock()
                ok_on, _ = capability_registry.apply_value("perf.gaming_mute_wallpaper", True)
                self.assertTrue(ok_on)
                m_mute.assert_not_called()
                self.assertTrue(pb.read_state()["gaming_mute_wallpaper"])

                # apply_subsystems=False skips runtime IPC
                pb.set_auto_policy(gaming_mute_wallpaper=False, apply_subsystems=False)
                m_mute.assert_not_called()


if __name__ == "__main__":
    unittest.main()
