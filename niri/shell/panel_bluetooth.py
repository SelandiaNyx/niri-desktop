"""Bluetooth page: BlueZ D-Bus adapter power, discovery, pairing, battery status, and boot policy."""
from __future__ import annotations

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk

from _panel_runtime import (
    AsyncGate,
    clear_container,
    guarded,
    set_widgets_sensitive,
    snapshot_changed,
    widget_alive,
)
import bluetooth_backend as backend
from bluetooth_controls import BluetoothPolicyControls
from control_widgets import (
    card_grid,
    data_row,
    grid_add,
    icon,
    inline_confirm_bar,
    pack,
    setting_row,
    status_badge,
    style,
    wrap_label,
)
from i18n import tr
from omni_ui import bento_card, omni_slider


class BluetoothPage(Gtk.Box):
    def __init__(self, panel):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self.panel = panel
        self.busy = False
        self.adapter_path = None
        self._guard = False
        self._soft_blocked = False
        self._hard_blocked = False
        self._can_unblock_without_adapter = False
        self._sticky_notice = ""
        self._scan_timer = None
        self._poll_timer = None
        self._discovering = False
        self._gate = AsyncGate()

        # Missing packages are auto-detected inline inside each feature card.

        self.notice = pack(self, wrap_label("", "hint"))
        self.notice.set_no_show_all(True)

        adapter_card = bento_card(tr("BLUETOOTH ADAPTER", "蓝牙适配器"),
                                  tr("Controls BlueZ over D-Bus for power, discovery, pairing, trust, and battery reporting",
                                     "通过 BlueZ 总线控制适配器电源、扫描配对、信任状态与电量读取"),
                                  icon_name="bluetooth-active-symbolic", live=True)
        self.power_switch = Gtk.Switch()
        self.power_switch.connect("state-set", self._on_power_toggle)
        pack(adapter_card, setting_row(tr("Bluetooth power", "蓝牙开关"), self.power_switch,
                                       tr("Power on the adapter to connect paired devices or scan nearby",
                                          "开启后可连接已配对设备或扫描附近设备")))
        btn_row = pack(adapter_card, Gtk.Box(spacing=8))
        self.scan_btn = style(Gtk.Button(label=tr("Scan nearby devices (15s)", "扫描附近设备（15 秒）")), "accent-button")
        self.scan_btn.connect("clicked", lambda _: self._toggle_scan())
        refresh_btn = Gtk.Button(label=tr("Refresh", "刷新"))
        refresh_btn.connect("clicked", lambda _: self.refresh())
        pack(btn_row, self.scan_btn, True)
        pack(btn_row, refresh_btn)
        self.confirm_slot = pack(adapter_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        self.confirm_slot.set_no_show_all(True)
        pack(self, adapter_card)

        wide = getattr(panel, "panel_width", 1200) >= 1020
        grid = pack(self, card_grid(wide, 12))

        paired_card = bento_card(tr("PAIRED DEVICES", "已配对设备"), icon_name="audio-headphones-symbolic", live=True)
        self.paired_box = pack(paired_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        grid_add(grid, paired_card)

        found_card = bento_card(tr("NEARBY DEVICES", "附近设备"), icon_name="network-wireless-signal-good-symbolic", live=True)
        self.found_box = pack(found_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        grid_add(grid, found_card)

        # Adapter Discovery & Auto-Enable Policy
        policy_card = bento_card(tr("ADAPTER VISIBILITY & BOOT POLICY", "蓝牙可见性与开机策略"),
                                 tr("Sets BlueZ DiscoverableTimeout over D-Bus and default adapter power at login",
                                    "通过 BlueZ 总线设置可被发现超时，并配置登录时默认电源策略"),
                                 icon_name="bluetooth-active-symbolic", live=True)
        pack(policy_card, omni_slider(self.panel, "bt.discoverable_timeout", tr("Discoverable timeout", "可发现超时"), 30, 300, 30, unit="s")[0])
        pack(policy_card, BluetoothPolicyControls(panel))
        pack(self, policy_card)

        self.connect("destroy", lambda *_: self.suspend())

    def _set_notice(self, message: str):
        self.notice.set_text(message)
        self.notice.set_visible(bool(message))

    def _clear_confirm(self):
        clear_container(self.confirm_slot)
        self.confirm_slot.hide()

    def suspend(self):
        self._gate.invalidate()
        self.busy = False
        for attr in ("_scan_timer", "_poll_timer"):
            src = getattr(self, attr, None)
            setattr(self, attr, None)
            if src is not None:
                GLib.source_remove(src)
        if self._discovering and self.adapter_path:
            self._discovering = False
            path = self.adapter_path
            self.panel.work(lambda: backend.set_discovery(path, False), commit=False)

    def refresh(self, *, preserve_notice: bool = False):
        if not preserve_notice:
            self._sticky_notice = ""
        token = self._gate.next()
        self.busy = True

        def _on_done(state):
            if not self._gate.is_current(token) or not widget_alive(self, self.panel):
                return
            self._done(state)

        def _on_failed(err):
            if not self._gate.is_current(token) or not widget_alive(self, self.panel):
                return
            self._failed(err)

        self.panel.work(backend.read_state, _on_done, _on_failed)

    def _done(self, state):
        self.busy = False
        self._render(state if isinstance(state, dict) else {})

    def _failed(self, err):
        self.busy = False
        self._set_notice(str(err))

    def _render(self, state: dict):
        adapter = state.get("adapter")
        rfkill = state.get("rfkill") if isinstance(state.get("rfkill"), dict) else {}
        self.adapter_path = adapter.get("path") if isinstance(adapter, dict) else None
        powered = bool(isinstance(adapter, dict) and adapter.get("powered"))
        power_state = str(adapter.get("power_state") or "") if isinstance(adapter, dict) else ""
        hard_blocked = bool(
            (isinstance(adapter, dict) and adapter.get("hard_blocked"))
            or rfkill.get("hard_blocked")
        )
        soft_blocked = bool(
            (isinstance(adapter, dict) and (adapter.get("soft_blocked") or power_state == "off-blocked"))
            or rfkill.get("soft_blocked")
        )
        self._hard_blocked = hard_blocked
        self._soft_blocked = soft_blocked
        self._can_unblock_without_adapter = (adapter is None and soft_blocked and not hard_blocked)
        can_toggle = (adapter is not None and (powered or not hard_blocked)) or self._can_unblock_without_adapter
        self._discovering = bool(isinstance(adapter, dict) and adapter.get("discovering"))
        with guarded(self, "_guard"):
            self.power_switch.set_sensitive(can_toggle)
            self.power_switch.set_active(powered)
            self.power_switch.set_state(powered)
        self.scan_btn.set_sensitive(powered)
        self.scan_btn.set_label(
            tr("Stop scanning", "停止扫描") if self._discovering else tr("Scan nearby devices (15s)", "扫描附近设备（15 秒）")
        )
        if self._sticky_notice:
            self._set_notice(self._sticky_notice)
        elif hard_blocked and not powered:
            self._set_notice(tr(
                "Bluetooth is locked by a hardware kill switch (rfkill hard block). Disable the physical switch or BIOS/UEFI lock first.",
                "蓝牙已被硬件开关锁定（rfkill 硬禁用），请先关闭机身物理无线开关或 BIOS/UEFI 锁定。",
            ))
        elif not adapter and self._can_unblock_without_adapter:
            self._set_notice(tr(
                "Bluetooth is soft-blocked (rfkill). Turn the switch on to unblock Bluetooth automatically (Wi-Fi stays unchanged).",
                "蓝牙当前处于软件禁用状态（rfkill 软禁用）。开启开关将自动仅解除蓝牙禁用（不影响 Wi-Fi）。",
            ))
        elif not adapter:
            self._set_notice(state.get("error") or tr("No Bluetooth adapter detected.", "未检测到蓝牙适配器。"))
        elif soft_blocked and not powered:
            self._set_notice(tr(
                "Bluetooth is soft-blocked (rfkill). Turn the switch on to unblock and power on the adapter (Wi-Fi stays unchanged).",
                "蓝牙当前处于软件禁用状态（rfkill 软禁用）。开启开关将自动解除蓝牙禁用并通电（不影响 Wi-Fi）。",
            ))
        else:
            self._set_notice("")

        devices = [d for d in (state.get("devices") or []) if isinstance(d, dict)]
        paired = [d for d in devices if d.get("paired")]
        nearby = [d for d in devices if not d.get("paired")][:15]

        paired_snap = tuple(
            (
                d.get("path", ""),
                d.get("name", ""),
                d.get("address", ""),
                d.get("battery"),
                bool(d.get("trusted")),
                bool(d.get("connected")),
            )
            for d in paired
        )
        if snapshot_changed(self.paired_box, paired_snap):
            clear_container(self.paired_box)
            if not paired:
                pack(self.paired_box, wrap_label(tr("No paired Bluetooth devices yet.", "还没有已配对的蓝牙设备。"), "hint"))
            for dev in paired:
                d_name = str(dev.get("name") or dev.get("address") or "")
                d_addr = str(dev.get("address") or "")
                d_path = str(dev.get("path") or "")
                d_conn = bool(dev.get("connected"))
                d_trust = bool(dev.get("trusted"))
                info = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=1)
                info._row_expand = True
                pack(info, wrap_label(d_name, "control-label"))
                meta = [d_addr] if d_addr else []
                if dev.get("battery") is not None:
                    meta.append(tr(f"Battery {dev['battery']}%", f"电量 {dev['battery']}%"))
                if d_trust:
                    meta.append(tr("Trusted", "已信任"))
                pack(info, wrap_label(" · ".join(meta), "hint"))

                badges = Gtk.Box(spacing=6)
                if d_conn:
                    pack(badges, status_badge(tr("Connected", "已连接"), "ok"))
                conn_btn = style(Gtk.Button(label=tr("Disconnect", "断开") if d_conn else tr("Connect", "连接")), "small-button")
                conn_btn.connect("clicked", lambda b, p=d_path, en=not d_conn: self._connect(p, en, b))
                trust_btn = style(Gtk.Button(label=tr("Untrust", "取消信任") if d_trust else tr("Trust", "信任")), "small-button")
                trust_btn.connect("clicked", lambda b, p=d_path, tr_val=not d_trust: self._trust(p, tr_val, b))
                rem_btn = style(Gtk.Button(label="×"), "flat")
                rem_btn.set_tooltip_text(tr("Remove device", "移除设备"))
                rem_btn.connect("clicked", lambda _b, d=dev: self._ask_remove(d))
                pack(badges, conn_btn)
                pack(badges, trust_btn)
                pack(badges, rem_btn)
                pack(self.paired_box, data_row(icon("bluetooth-active-symbolic", 18), info, badges))
            self.paired_box.show_all()

        nearby_snap = (
            self._discovering,
            tuple(
                (d.get("path", ""), d.get("name", ""), d.get("address", ""), d.get("rssi"))
                for d in nearby
            ),
        )
        if snapshot_changed(self.found_box, nearby_snap):
            clear_container(self.found_box)
            if not nearby:
                pack(self.found_box, wrap_label(
                    tr("Scanning… put your device into pairing mode.", "正在扫描周围蓝牙设备，请将设备置于配对模式…")
                    if self._discovering else tr("Click Scan to discover nearby devices.", "点击「扫描附近设备」以发现可配对设备。"),
                    "hint",
                ))
            for dev in nearby:
                d_name = str(dev.get("name") or dev.get("address") or "")
                d_addr = str(dev.get("address") or "")
                d_path = str(dev.get("path") or "")
                info = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=1)
                info._row_expand = True
                pack(info, wrap_label(d_name, "control-label"))
                sub = d_addr + (f" · RSSI {dev['rssi']}" if dev.get("rssi") is not None else "")
                pack(info, wrap_label(sub, "hint"))
                pair_btn = style(Gtk.Button(label=tr("Pair & connect", "配对并连接")), "small-button")
                pair_btn.connect("clicked", lambda b, p=d_path: self._pair(p, b))
                pack(self.found_box, data_row(icon("bluetooth-active-symbolic", 16), info, pair_btn))
            self.found_box.show_all()

    def _on_power_toggle(self, _switch, state):
        if self._guard:
            return False
        target = bool(state)
        prev = bool(self.power_switch.get_state())
        path = self.adapter_path
        if not path and not (target and self._can_unblock_without_adapter):
            with guarded(self, "_guard"):
                self.power_switch.set_active(prev)
                self.power_switch.set_state(prev)
            return True
        if target and self._hard_blocked:
            msg = tr(
                "Bluetooth is locked by a hardware kill switch (rfkill hard block). Disable the physical switch or BIOS/UEFI lock first.",
                "蓝牙已被硬件开关锁定（rfkill 硬禁用），请先关闭机身物理无线开关或 BIOS/UEFI 锁定。",
            )
            self._sticky_notice = msg
            self._set_notice(msg)
            with guarded(self, "_guard"):
                self.power_switch.set_active(prev)
                self.power_switch.set_state(prev)
            return True
        self._sticky_notice = ""
        self._gate.invalidate()
        set_widgets_sensitive((self.power_switch, self.scan_btn), False)
        if target and self._soft_blocked:
            self._set_notice(tr("Unblocking and enabling Bluetooth…", "正在解除蓝牙软禁用并开启…"))
        elif target:
            self._set_notice(tr("Enabling Bluetooth…", "正在开启蓝牙…"))
        else:
            self._set_notice(tr("Disabling Bluetooth…", "正在关闭蓝牙…"))

        op = (lambda: backend.set_power(path, target)) if path else backend.enable_bluetooth

        def _on_ok(_res):
            if not widget_alive(self, self.panel):
                return
            self._sticky_notice = ""
            self.refresh()

        def _on_err(err):
            if not widget_alive(self, self.panel):
                return
            msg = str(err)
            self._sticky_notice = msg
            with guarded(self, "_guard"):
                self.power_switch.set_active(prev)
                self.power_switch.set_state(prev)
            set_widgets_sensitive((self.power_switch,), not self._hard_blocked or prev)
            self._set_notice(msg)
            fb = getattr(self.panel, "feedback", None)
            if callable(fb):
                fb(msg, True)
            self.refresh(preserve_notice=True)

        self.panel.work(op, _on_ok, _on_err, commit=True)
        return True

    def _toggle_scan(self):
        if not self.adapter_path:
            return
        path = self.adapter_path
        if self._discovering:
            self.suspend()
            self.refresh()
            return
        self._gate.invalidate()
        set_widgets_sensitive((self.scan_btn,), False)
        self.panel.work(
            lambda: backend.set_discovery(path, True),
            lambda _: self._start_scan_timers(),
            lambda err: (set_widgets_sensitive((self.scan_btn,), True), self._set_notice(str(err))),
            commit=True,
        )

    def _start_scan_timers(self):
        self._discovering = True
        set_widgets_sensitive((self.scan_btn,), True)
        self.refresh()
        if self._poll_timer is None:
            self._poll_timer = GLib.timeout_add_seconds(3, self._scan_poll)
        if self._scan_timer is not None:
            GLib.source_remove(self._scan_timer)
        self._scan_timer = GLib.timeout_add_seconds(15, self._auto_stop_scan)

    def _scan_poll(self):
        if not self._discovering or not widget_alive(self, self.panel):
            self._poll_timer = None
            return GLib.SOURCE_REMOVE
        self.refresh()
        return GLib.SOURCE_CONTINUE

    def _auto_stop_scan(self):
        self._scan_timer = None
        self.suspend()
        if widget_alive(self, self.panel):
            self.refresh()
        return GLib.SOURCE_REMOVE

    def _pair(self, path: str, btn: Gtk.Widget | None = None):
        if not path:
            return
        self._gate.invalidate()
        set_widgets_sensitive((btn,), False)
        self._set_notice(tr("Pairing device…", "正在配对设备…"))
        def op():
            backend.pair_device(path)
            backend.set_trusted(path, True)
            backend.connect_device(path, True)
        self.panel.work(
            op,
            lambda _: (set_widgets_sensitive((btn,), True), self.refresh()),
            lambda err: (set_widgets_sensitive((btn,), True), self._set_notice(str(err))),
            commit=True,
        )

    def _connect(self, path: str, enable: bool, btn: Gtk.Widget | None = None):
        if not path:
            return
        self._gate.invalidate()
        set_widgets_sensitive((btn,), False)
        self._set_notice(tr("Connecting…" if enable else "Disconnecting…", "正在连接…" if enable else "正在断开…"))
        self.panel.work(
            lambda: backend.connect_device(path, enable),
            lambda _: (set_widgets_sensitive((btn,), True), self.refresh()),
            lambda err: (set_widgets_sensitive((btn,), True), self._set_notice(str(err))),
            commit=True,
        )

    def _trust(self, path: str, trusted: bool, btn: Gtk.Widget | None = None):
        if not path:
            return
        self._gate.invalidate()
        set_widgets_sensitive((btn,), False)
        self.panel.work(
            lambda: backend.set_trusted(path, trusted),
            lambda _: (set_widgets_sensitive((btn,), True), self.refresh()),
            lambda err: (set_widgets_sensitive((btn,), True), self._set_notice(str(err))),
            commit=True,
        )

    def _ask_remove(self, dev: dict):
        self._clear_confirm()
        d_name = str(dev.get("name") or dev.get("address") or "")
        d_path = str(dev.get("path") or "")
        bar, cancel = inline_confirm_bar(
            tr(f"Remove paired device “{d_name}”?", f"确认移除已配对设备“{d_name}”？"),
            tr("Remove", "确认移除"),
            lambda: self._do_remove(d_path),
            self._clear_confirm,
        )
        self.confirm_slot.add(bar)
        self.confirm_slot.set_no_show_all(False)
        self.confirm_slot.show_all()
        self.confirm_slot.set_no_show_all(True)
        cancel.grab_focus()

    def _do_remove(self, device_path: str):
        self._clear_confirm()
        adapter = self.adapter_path
        if not adapter or not device_path:
            return
        self._gate.invalidate()
        self.panel.work(lambda: backend.remove_device(adapter, device_path), lambda _: self.refresh(),
                        lambda err: self._set_notice(str(err)), commit=True)
