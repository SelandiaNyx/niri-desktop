"""Remote access, streaming, file sync, cloud remotes, and Android mirroring page."""
from __future__ import annotations

import shutil
import subprocess

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk

from _panel_runtime import AsyncGate, clear_container, snapshot_changed, widget_alive
from control_widgets import card_grid, data_row, grid_add, pack, status_badge, wrap_label
import frontend_state
from i18n import tr
from omni_ui import (
    SubtabBar,
    bento_card,
    omni_action_grid,
    omni_slider,
    omni_switch,
    run_terminal_command,
)


SUNSHINE_PRIMARY_UNIT = "app-dev.lizardbyte.app.Sunshine.service"
SUNSHINE_FALLBACK_UNIT = "sunshine.service"


def probe_sunshine_service() -> dict:
    """Inspect real user systemd status for ``app-dev.lizardbyte.app.Sunshine.service``."""
    installed_bin = bool(shutil.which("sunshine"))
    if not shutil.which("systemctl"):
        return {
            "unit": SUNSHINE_PRIMARY_UNIT,
            "found": installed_bin,
            "active": False,
            "enabled": False,
            "active_state": "unknown",
            "enabled_state": "unknown",
        }
    for unit in (SUNSHINE_PRIMARY_UNIT, SUNSHINE_FALLBACK_UNIT):
        try:
            res = subprocess.run(
                [
                    "systemctl", "--user", "show",
                    "-p", "LoadState", "-p", "ActiveState", "-p", "UnitFileState",
                    "--value", unit,
                ],
                capture_output=True, text=True, timeout=4,
            )
            lines = [ln.strip().lower() for ln in (res.stdout or "").splitlines()]
            load_state = lines[0] if len(lines) > 0 else ""
            active_state = lines[1] if len(lines) > 1 else ""
            enabled_state = lines[2] if len(lines) > 2 else ""
            if load_state and load_state != "not-found":
                return {
                    "unit": unit,
                    "found": True,
                    "active": active_state == "active",
                    "enabled": enabled_state in ("enabled", "static", "indirect"),
                    "active_state": active_state or "inactive",
                    "enabled_state": enabled_state or "disabled",
                }
        except (OSError, subprocess.SubprocessError):
            break
    return {
        "unit": SUNSHINE_PRIMARY_UNIT,
        "found": False,
        "active": False,
        "enabled": False,
        "active_state": "not-found",
        "enabled_state": "not-found",
    }


class RemotePage(Gtk.Box):
    SUBTABS = (
        ("streaming", "Streaming & SSH", "串流与 SSH"),
        ("sharing", "Sync & Cloud", "文件同步与云挂载"),
        ("mobile", "Scrcpy & ADB", "安卓投屏与 ADB"),
    )

    def __init__(self, panel):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self.panel = panel
        self._gate = AsyncGate()
        self.connect("destroy", lambda *_: self.suspend())
        wide = getattr(panel, "panel_width", 1200) >= 1020

        # Missing packages are auto-detected inline inside each feature card.
        self.subtabs = SubtabBar(self.SUBTABS, lambda k: self.stack.set_visible_child_name(k))
        pack(self, self.subtabs)

        self.stack = Gtk.Stack()
        self.stack.set_hhomogeneous(False)
        self.stack.set_vhomogeneous(False)
        self.stack.set_transition_type(Gtk.StackTransitionType.CROSSFADE)
        self.stack.set_transition_duration(120)

        self.stack.add_named(self._build_streaming(wide), "streaming")
        self.stack.add_named(self._build_sharing(wide), "sharing")
        self.stack.add_named(self._build_mobile(wide), "mobile")
        pack(self, self.stack, True)

    def _build_streaming(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))

        sun = bento_card(tr("SUNSHINE STREAMING HOST", "Sunshine 串流服务"),
                         tr("Controls user app-dev.lizardbyte.app.Sunshine.service for Moonlight streaming clients",
                            "启停用户级 app-dev.lizardbyte.app.Sunshine.service，供 Moonlight 客户端连接串流"),
                         icon_name="video-display-symbolic", live=True, requires=("sunshine",))
        pack(sun, omni_switch(self.panel, "remote.sunshine_enabled", tr("Enable Sunshine user service", "启用 Sunshine 后台服务"))[0])
        self.sunshine_status_box = pack(sun, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4))
        grid_add(grid, sun)

        ssh = bento_card(tr("OPENSSH SERVER", "OpenSSH 远程登录"),
                         tr("Starts or stops system sshd.service via Polkit", "通过 Polkit 控制 sshd.service 启停"),
                         icon_name="network-server-symbolic", live=True, requires=("openssh",))
        pack(ssh, omni_switch(self.panel, "remote.sshd_enabled", tr("OpenSSH server (sshd.service)", "启用 OpenSSH 服务（sshd.service）"))[0])
        grid_add(grid, ssh)
        return page

    def _build_sharing(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))

        lan = bento_card(tr("SYNCTHING FILE SYNC", "Syncthing 文件同步"),
                         tr("Controls user syncthing.service for continuous folder synchronization",
                            "启停用户级 syncthing.service 执行后台目录同步"),
                         icon_name="folder-publicshare-symbolic", live=True, requires=("syncthing",))
        pack(lan, omni_switch(self.panel, "remote.syncthing_enabled", tr("Enable Syncthing user service", "启用 Syncthing 后台同步"))[0])
        grid_add(grid, lan)

        cloud = bento_card(tr("RCLONE CLOUD REMOTES", "Rclone 网盘配置"),
                           tr("Configure WebDAV, S3, OneDrive, or Google Drive remotes in terminal",
                              "在终端配置 WebDAV、S3 与各类网盘远端"),
                           icon_name="folder-remote-symbolic", live=True, requires=("rclone",))
        pack(cloud, wrap_label(tr("Run rclone config in a terminal to add or edit remotes, or inspect mounted storage on the Storage page.",
                                  "在终端运行 rclone 进行远端配置，或前往存储页查看当前挂载状态。"), "hint"))
        pack(cloud, omni_action_grid([
            (tr("Open rclone config", "终端配置 rclone"), "utilities-terminal-symbolic",
             lambda: self.panel.launch_external(run_terminal_command(["rclone", "config"], title=tr("Rclone Configuration", "Rclone 网盘配置"))),
             ("rclone",)),
            (tr("Open Storage page", "查看磁盘挂载页"), "drive-harddisk-symbolic",
             lambda: self.panel.select_control_tab("storage")),
        ]))
        grid_add(grid, cloud)
        return page

    def _build_mobile(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))

        scr = bento_card(tr("SCRCPY ANDROID MIRRORING", "Scrcpy 安卓投屏"),
                         tr("Mirrors and controls an ADB-connected Android device over USB or Wi-Fi",
                            "通过 USB 或 Wi-Fi 投屏并控制已连接 ADB 的安卓设备"),
                         icon_name="phone-symbolic", live=True, requires=("scrcpy",))
        pack(scr, omni_slider(self.panel, "remote.scrcpy_bitrate", tr("Video bitrate", "视频码率"), 4, 40, 2, unit=" Mbps")[0])
        pack(scr, omni_switch(self.panel, "remote.scrcpy_audio", tr("Forward Android audio", "转发设备音频至桌面"))[0])
        pack(scr, omni_switch(self.panel, "remote.scrcpy_turn_screen_off", tr("Turn off phone display while mirroring", "投屏时关闭手机屏幕"))[0])

        def _launch_scrcpy():
            cmd = ["scrcpy", "-b", f"{int(frontend_state.get('remote.scrcpy_bitrate', 16))}M"]
            if not frontend_state.get("remote.scrcpy_audio", True):
                cmd.append("--no-audio")
            if frontend_state.get("remote.scrcpy_turn_screen_off", True):
                cmd.append("--turn-screen-off")
            self.panel.launch_external(cmd)

        pack(scr, omni_action_grid([
            (tr("Start Scrcpy", "启动 Scrcpy"), "media-playback-start-symbolic", _launch_scrcpy, ("scrcpy",)),
            (tr("Scan ADB devices", "刷新 ADB 设备"), "view-refresh-symbolic", self.refresh, ("android-tools",)),
        ]))
        grid_add(grid, scr)

        adb_card = bento_card(tr("ADB CONNECTED DEVICES", "已连接的 ADB 设备"),
                              icon_name="drive-removable-media-symbolic", live=True)
        self.adb_box = pack(adb_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        grid_add(grid, adb_card)
        return page

    def select_subtab(self, key: str | None):
        if key:
            self.subtabs.select(key, notify=True)

    def cycle_subtab(self, delta: int):
        self.subtabs.cycle(delta)

    def suspend(self):
        self._gate.invalidate()

    def refresh(self):
        token = self._gate.next()

        def probe_all():
            sunshine = probe_sunshine_service()
            if not shutil.which("adb"):
                devices = None
            else:
                try:
                    res = subprocess.run(["adb", "devices", "-l"], capture_output=True, text=True, timeout=4)
                    devices = [ln.strip() for ln in res.stdout.splitlines()[1:] if ln.strip()]
                except (OSError, subprocess.SubprocessError):
                    devices = []
            return sunshine, devices

        def _done(payload):
            if not self._gate.is_current(token) or not widget_alive(self, self.panel):
                return
            self._render_remote(payload)

        self.panel.work(probe_all, _done)

    def _render_remote(self, payload):
        sunshine, devices = payload
        self._render_sunshine(sunshine if isinstance(sunshine, dict) else {})
        self._render_adb(devices)

    def _render_sunshine(self, st: dict):
        unit = str(st.get("unit") or SUNSHINE_PRIMARY_UNIT)
        found = bool(st.get("found"))
        active = bool(st.get("active"))
        enabled = bool(st.get("enabled"))
        if not snapshot_changed(self.sunshine_status_box, (unit, found, active, enabled)):
            return
        clear_container(self.sunshine_status_box)
        if not found:
            badge_txt, kind = tr("Unit not found", "未检测到服务单元"), "warn"
        elif active:
            badge_txt, kind = tr("Active", "运行中"), "ok"
        elif enabled:
            badge_txt, kind = tr("Enabled (stopped)", "已启用（未运行）"), "info"
        else:
            badge_txt, kind = tr("Inactive", "未运行"), "info"
        pack(self.sunshine_status_box, data_row(
            wrap_label(unit, "hint"),
            status_badge(badge_txt, kind),
        ))
        self.sunshine_status_box.show_all()

    def _render_adb(self, devices):
        snap = None if devices is None else tuple(str(x) for x in devices)
        if not snapshot_changed(self.adb_box, snap):
            return
        clear_container(self.adb_box)
        if snap is None:
            pack(self.adb_box, wrap_label(tr("android-tools (adb) is not installed.", "未安装 android-tools（adb）。"), "hint"))
        elif not snap:
            pack(self.adb_box, wrap_label(tr("No Android devices connected via USB or wireless ADB.", "当前没有通过 USB 或无线 ADB 连接的手机。"), "hint"))
        else:
            for line in snap:
                pack(self.adb_box, data_row(wrap_label(line, "control-label"), status_badge("ADB", "ok")))
        self.adb_box.show_all()
