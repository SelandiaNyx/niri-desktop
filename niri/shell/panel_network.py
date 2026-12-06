"""Network, VPN, and Proxy page: NetworkManager Wi-Fi/Ethernet, Tailscale, session proxy, and DNS."""
from __future__ import annotations

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk

from _panel_runtime import (
    AsyncGate,
    TimerBag,
    clear_container,
    guarded,
    set_widgets_sensitive,
    snapshot_changed,
    widget_alive,
)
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
import network_backend as backend
from omni_ui import (
    SubtabBar,
    bento_card,
    omni_combo,
    omni_entry,
    omni_segmented,
    omni_switch,
)


class NetworkPage(Gtk.Box):
    SUBTABS = (
        ("lan", "Wi-Fi & Ethernet", "无线与有线"),
        ("vpn", "VPN & Mesh", "VPN 与组网"),
        ("proxy", "Proxy & DNS", "代理与 DNS"),
    )

    def __init__(self, panel):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self.panel = panel
        self.busy = False
        self.loaded = False
        self._guard = False
        self._connect_ssid = None
        self._hotspot_active = False
        self._hotspot_info: dict | None = None
        self._gate = AsyncGate()
        self._timers = TimerBag(getattr(panel, "pending", None))
        self.connect("destroy", lambda *_: self.suspend())

        # Missing packages are auto-detected inline inside each feature card.
        self.subtabs = SubtabBar(self.SUBTABS, lambda k: self.stack.set_visible_child_name(k))
        pack(self, self.subtabs)

        self.notice = pack(self, wrap_label("", "hint"))
        self.notice.set_selectable(True)
        self.notice.set_no_show_all(True)

        self.stack = Gtk.Stack()
        self.stack.set_hhomogeneous(False)
        self.stack.set_vhomogeneous(False)
        self.stack.set_transition_type(Gtk.StackTransitionType.CROSSFADE)
        self.stack.set_transition_duration(120)

        wide = getattr(panel, "panel_width", 1200) >= 1020
        self.stack.add_named(self._build_lan(wide), "lan")
        self.stack.add_named(self._build_vpn(wide), "vpn")
        self.stack.add_named(self._build_proxy(wide), "proxy")
        pack(self, self.stack, True)

    def _build_lan(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))

        wifi_card = bento_card(tr("WI-FI & HOTSPOT", "无线网络与热点"),
                               tr("Manage Wi-Fi radio, scan access points, join networks, and toggle hotspot via NetworkManager",
                                  "通过 NetworkManager 控制无线开关、扫描接入点、连接网络与启停热点"),
                               icon_name="network-wireless-symbolic", live=True)
        self.wifi_switch = Gtk.Switch()
        self.wifi_switch.connect("state-set", self._on_wifi_toggle)
        pack(wifi_card, setting_row(tr("Wi-Fi radio", "Wi-Fi 开关"), self.wifi_switch,
                                    tr("Toggle wireless network adapter via nmcli", "通过 nmcli 控制无线网卡射频开关")))

        ctrl_row = pack(wifi_card, Gtk.Box(spacing=8))
        self.scan_btn = style(Gtk.Button(label=tr("Scan Wi-Fi", "扫描附近网络")), "accent-button")
        self.scan_btn.connect("clicked", lambda _: self.refresh(rescan=True))
        self.hotspot_btn = Gtk.Button(label=tr("Start hotspot", "开启个人热点"))
        self.hotspot_btn.connect("clicked", self._on_hotspot)
        pack(ctrl_row, self.scan_btn, True)
        pack(ctrl_row, self.hotspot_btn, True)

        self.pw_box = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6), "data-row")
        self.pw_title = pack(self.pw_box, wrap_label("", "control-label"))
        pw_row = pack(self.pw_box, Gtk.Box(spacing=8))
        self.pw_entry = pack(pw_row, Gtk.Entry(), True)
        self.pw_entry.set_visibility(False)
        self.pw_entry.set_placeholder_text(tr("Wi-Fi password", "请输入 Wi-Fi 密码"))
        self.pw_entry.connect("activate", lambda _: self._submit_wifi_join())
        cancel_pw = Gtk.Button(label=tr("Cancel", "取消"))
        cancel_pw.connect("clicked", lambda _: self._hide_pw())
        self.join_pw_btn = style(Gtk.Button(label=tr("Connect", "连接")), "accent-button")
        self.join_pw_btn.connect("clicked", lambda _: self._submit_wifi_join())
        pack(pw_row, cancel_pw)
        pack(pw_row, self.join_pw_btn)
        self.pw_box.set_no_show_all(True)
        pack(wifi_card, self.pw_box)

        self.ap_list = pack(wifi_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        grid_add(grid, wifi_card)

        right_col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        ref_btn = style(Gtk.Button(label=tr("Refresh", "刷新")), "small-button")
        ref_btn.connect("clicked", lambda _: self.refresh(rescan=False))
        active_card = bento_card(tr("ACTIVE INTERFACES", "当前活动连接"),
                                 icon_name="network-wired-symbolic", live=True, header_extra=ref_btn)
        self.active_box = pack(active_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        pack(right_col, active_card)

        prof_card = bento_card(tr("SAVED PROFILES & LINK POLICY", "已保存网络与连接策略"),
                               icon_name="network-workgroup-symbolic", live=True)
        self.confirm_slot = pack(prof_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        self.confirm_slot.set_no_show_all(True)
        self.profile_box = pack(prof_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        pack(prof_card, omni_switch(self.panel, "net.metered", tr("Metered connection (limit background updates)", "按流量计费连接（限制后台更新）"))[0])
        pack(right_col, prof_card)
        grid_add(grid, right_col)
        return page

    def _build_vpn(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))

        ts = bento_card(tr("TAILSCALE MESH VPN", "Tailscale 异地组网"),
                        tr("Connects this host to your Tailscale tailnet via tailscaled", "通过 tailscaled 守护进程接入 Tailscale 虚拟组网"),
                        icon_name="network-workgroup-symbolic", live=True, requires=("tailscale",))
        pack(ts, omni_switch(self.panel, "net.tailscale_active", tr("Connect to Tailnet", "接入 Tailscale 网络"),
                             tr("Runs tailscale up / down via Polkit", "通过 Polkit 授权启停 Tailscale 连接"))[0])
        grid_add(grid, ts, full_width=True)
        return page

    def _build_proxy(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))

        px = bento_card(tr("SESSION SYSTEM PROXY", "会话级系统代理"),
                        tr("Writes ~/.config/environment.d/95-selandia-proxy.conf and syncs systemd --user",
                           "写入 ~/.config/environment.d/95-selandia-proxy.conf 并同步至 systemd 用户会话"),
                        icon_name="preferences-system-network-proxy-symbolic", live=True)
        pack(px, omni_segmented(self.panel, "net.proxy_mode", tr("Proxy mode", "代理模式"), [
            ("direct", tr("Direct", "直连")),
            ("manual", tr("Manual Proxy", "手动代理")),
        ])[0])
        pack(px, omni_entry(self.panel, "net.proxy_http", tr("HTTP / HTTPS Proxy", "HTTP / HTTPS 代理地址"), "127.0.0.1:7897", button_label=tr("Apply", "保存"))[0])
        pack(px, omni_entry(self.panel, "net.proxy_socks", tr("SOCKS5 Proxy", "SOCKS5 代理地址"), "127.0.0.1:7897", button_label=tr("Apply", "保存"))[0])
        pack(px, omni_entry(self.panel, "net.proxy_bypass", tr("Bypass hosts (NO_PROXY)", "忽略代理列表（NO_PROXY）"), "localhost,127.0.0.1", button_label=tr("Save", "保存"))[0])
        grid_add(grid, px)

        dns = bento_card(tr("DNS RESOLVER & IPv6", "DNS 与 IPv6 配置"),
                         tr("Applies DNS servers and IPv6 method to the active NetworkManager connection",
                            "直接修改当前活动 NetworkManager 连接的 DNS 与 IPv6 策略"),
                         icon_name="network-transmit-receive-symbolic", live=True)
        pack(dns, omni_combo(self.panel, "net.dns_preset", tr("DNS provider preset", "DNS 上游预设"), [
            ("auto", tr("Automatic (DHCP)", "自动（DHCP）")),
            ("cloudflare", "Cloudflare (1.1.1.1)"),
            ("alidns", tr("AliDNS (223.5.5.5)", "阿里 DNS（223.5.5.5）")),
            ("quad9", "Quad9 (9.9.9.9)"),
        ])[0])
        pack(dns, omni_segmented(self.panel, "net.ipv6_mode", tr("IPv6 mode", "IPv6 模式"), [
            ("auto", tr("Auto", "自动")),
            ("disabled", tr("Disabled", "禁用")),
        ])[0])
        grid_add(grid, dns)
        return page

    def select_subtab(self, key: str | None):
        if key:
            self.subtabs.select(key, notify=True)

    def cycle_subtab(self, delta: int):
        self.subtabs.cycle(delta)

    def _set_notice(self, message: str):
        self.notice.set_text(message)
        self.notice.set_visible(bool(message))

    def _hide_pw(self):
        self._connect_ssid = None
        self.pw_entry.set_text("")
        self.pw_box.hide()

    def suspend(self):
        self._timers.cancel_all()
        self._gate.invalidate()
        self.busy = False

    def _focus_pw_entry(self) -> bool:
        if widget_alive(self.pw_entry, self.panel):
            self.pw_entry.grab_focus()
        return False

    def _clear_confirm(self):
        clear_container(self.confirm_slot)
        self.confirm_slot.hide()

    def refresh(self, *, rescan: bool = False):
        token = self._gate.next()
        self.busy = True
        self.scan_btn.set_sensitive(False)
        self._set_notice(tr("Scanning Wi-Fi networks…", "正在扫描无线网络…") if rescan else tr("Reading network state…", "正在读取网络状态…"))

        def done(state):
            if not self._gate.is_current(token) or not widget_alive(self, self.panel):
                return
            state = state if isinstance(state, dict) else {}
            self.busy = False
            self.loaded = True
            self.scan_btn.set_sensitive(bool(state.get("wifi_enabled", False)))
            if not state.get("available"):
                self._set_notice(tr("NetworkManager is unavailable.", "NetworkManager 不可用。"))
            elif state.get("hotspot_active") and self._hotspot_info and self._hotspot_info.get("password"):
                ssid = self._hotspot_info.get("ssid") or "Selandia-Hotspot"
                pwd = self._hotspot_info["password"]
                self._set_notice(tr(
                    f"Hotspot active — SSID: {ssid} · Password: {pwd}",
                    f"个人热点已开启 — 名称：{ssid} · 密码：{pwd}",
                ))
            else:
                if not state.get("hotspot_active"):
                    self._hotspot_info = None
                self._set_notice("")
            self._render(state)

        def failed(err):
            if not self._gate.is_current(token) or not widget_alive(self, self.panel):
                return
            self.busy = False
            self.scan_btn.set_sensitive(True)
            self._set_notice(str(err))

        self.panel.work(lambda: backend.read_state(rescan=rescan), done, failed)

    def _render(self, state: dict):
        wifi_on = bool(state.get("wifi_enabled"))
        with guarded(self, "_guard"):
            self.wifi_switch.set_sensitive(True)
            self.wifi_switch.set_active(wifi_on)
            self.wifi_switch.set_state(wifi_on)
        self._hotspot_active = bool(state.get("hotspot_active"))
        self.hotspot_btn.set_label(tr("Stop hotspot", "关闭个人热点") if self._hotspot_active else tr("Start hotspot", "开启个人热点"))
        self.hotspot_btn.set_sensitive(wifi_on)

        actives = [d for d in (state.get("active") or []) if isinstance(d, dict)]
        active_snap = tuple(
            (
                d.get("connection", ""),
                d.get("device", ""),
                d.get("ip4", ""),
                d.get("gateway", ""),
                tuple((d.get("dns") or [])[:2]),
                d.get("type", ""),
            )
            for d in actives
        )
        if snapshot_changed(self.active_box, active_snap):
            clear_container(self.active_box)
            if not actives:
                pack(self.active_box, wrap_label(tr("No active network interface.", "当前没有活动网络连接。"), "hint"))
            for dev in actives:
                col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
                col._row_expand = True
                pack(col, wrap_label(f"{dev.get('connection', '')}  ({dev.get('device', '')})", "control-label"))
                dns = dev.get("dns") or []
                details = [part for part in (
                    f"IP: {dev['ip4']}" if dev.get("ip4") else "",
                    f"GW: {dev['gateway']}" if dev.get("gateway") else "",
                    f"DNS: {', '.join(str(x) for x in dns[:2])}" if dns else "",
                ) if part]
                dev_type = str(dev.get("type") or "")
                pack(col, wrap_label(" · ".join(details) or dev_type, "hint"))
                pack(self.active_box, data_row(
                    icon("network-wired-symbolic" if dev_type == "ethernet" else "network-wireless-symbolic", 18),
                    col,
                    status_badge(tr("Connected", "已连接"), "ok"),
                ))
            self.active_box.show_all()

        aps = [a for a in (state.get("aps") or []) if isinstance(a, dict)][:18]
        ap_snap = (
            wifi_on,
            tuple(
                (a.get("ssid", ""), a.get("signal", 0), a.get("security", ""), a.get("freq", ""), bool(a.get("in_use")), bool(a.get("secured")))
                for a in aps
            ),
        )
        if snapshot_changed(self.ap_list, ap_snap):
            clear_container(self.ap_list)
            if not wifi_on:
                pack(self.ap_list, wrap_label(tr("Wi-Fi is turned off. Enable the switch above to scan nearby networks.",
                                                 "Wi-Fi 已关闭，打开上方开关即可扫描周围网络。"), "hint"))
            else:
                if not aps:
                    pack(self.ap_list, wrap_label(tr("No Wi-Fi networks found. Click Scan Wi-Fi to refresh.",
                                                     "暂未发现无线网络，点击「扫描附近网络」刷新。"), "hint"))
                for ap in aps:
                    ssid = str(ap.get("ssid") or "")
                    info = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=1)
                    info._row_expand = True
                    pack(info, wrap_label(ssid, "control-label"))
                    sub = f"{ap.get('signal', 0)}% · {ap.get('security', '')}" + (f" · {ap['freq']}" if ap.get("freq") else "")
                    pack(info, wrap_label(sub, "hint"))
                    if ap.get("in_use"):
                        action = status_badge(tr("Active", "当前连接"), "ok")
                    else:
                        action = style(Gtk.Button(label=tr("Connect", "连接")), "small-button")
                        action.connect("clicked", lambda b, item=ap: self._on_join_ap(item, b))
                    pack(self.ap_list, data_row(icon("network-wireless-symbolic", 16), info, action))
            self.ap_list.show_all()

        profiles = [p for p in (state.get("profiles") or []) if isinstance(p, dict)][:14]
        prof_snap = tuple(
            (p.get("id", ""), p.get("name", ""), p.get("type", ""), p.get("device", ""), bool(p.get("active")))
            for p in profiles
        )
        if snapshot_changed(self.profile_box, prof_snap):
            clear_container(self.profile_box)
            if not profiles:
                pack(self.profile_box, wrap_label(tr("No saved network profiles.", "没有已保存的网络配置。"), "hint"))
            for prof in profiles:
                p_id = str(prof.get("id") or "")
                p_name = str(prof.get("name") or "")
                p_active = bool(prof.get("active"))
                info = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=1)
                info._row_expand = True
                pack(info, wrap_label(p_name, "control-label"))
                sub = f"{prof.get('type', '')}" + (f" · {prof.get('device', '')}" if p_active else "")
                pack(info, wrap_label(sub, "hint"))
                toggle = style(Gtk.Button(label=tr("Disconnect", "断开") if p_active else tr("Connect", "连接")), "small-button")
                toggle.connect("clicked", lambda b, uid=p_id, en=not p_active: self._toggle_profile(uid, en, b))
                forget = style(Gtk.Button(label="×"), "flat")
                forget.set_tooltip_text(tr("Forget connection", "忘记此网络"))
                forget.connect("clicked", lambda _b, p=prof: self._ask_forget(p))
                pack(self.profile_box, data_row(info, toggle, forget))
            self.profile_box.show_all()

    def _on_wifi_toggle(self, _switch, state):
        if self._guard:
            return False
        self._gate.invalidate()
        set_widgets_sensitive((self.wifi_switch, self.scan_btn, self.hotspot_btn), False)
        self._set_notice(tr("Updating Wi-Fi radio…", "正在切换 Wi-Fi 开关…"))
        self.panel.work(
            lambda: backend.set_wifi_radio(bool(state)),
            lambda _: self.refresh(rescan=bool(state)),
            lambda err: (set_widgets_sensitive((self.wifi_switch,), True), self._set_notice(str(err)), self.refresh()),
            commit=True,
        )
        return True

    def _on_join_ap(self, ap: dict, btn: Gtk.Widget | None = None):
        ssid = str(ap.get("ssid") or "")
        if ap.get("secured"):
            self._connect_ssid = ssid
            self.pw_title.set_text(tr(f"Join “{ssid}”", f"连接“{ssid}”"))
            self.pw_entry.set_text("")
            self.pw_box.set_no_show_all(False)
            self.pw_box.show_all()
            self.pw_box.set_no_show_all(True)
            self._timers.idle("pw_focus", self._focus_pw_entry)
        else:
            self._run_connect(ssid, "", btn)

    def _submit_wifi_join(self):
        if not self._connect_ssid:
            return
        ssid, pw = self._connect_ssid, self.pw_entry.get_text()
        self._hide_pw()
        self._run_connect(ssid, pw, self.join_pw_btn)

    def _run_connect(self, ssid: str, password: str, btn: Gtk.Widget | None = None):
        self._gate.invalidate()
        set_widgets_sensitive((btn,), False)
        self._set_notice(tr(f"Connecting to {ssid}…", f"正在连接 {ssid}…"))
        self.panel.work(
            lambda: backend.connect_wifi(ssid, password),
            lambda _: (set_widgets_sensitive((btn,), True), self.panel.feedback(tr(f"Connected to {ssid}", f"已连接到 {ssid}")), self.refresh()),
            lambda err: (set_widgets_sensitive((btn,), True), self._set_notice(str(err))),
            commit=True,
        )

    def _toggle_profile(self, uuid: str, enable: bool, btn: Gtk.Widget | None = None):
        if not uuid:
            return
        self._gate.invalidate()
        set_widgets_sensitive((btn,), False)
        self._set_notice(tr("Updating connection…", "正在切换连接状态…"))
        self.panel.work(
            lambda: backend.activate_profile(uuid, enable),
            lambda _: (set_widgets_sensitive((btn,), True), self.refresh()),
            lambda err: (set_widgets_sensitive((btn,), True), self._set_notice(str(err))),
            commit=True,
        )

    def _ask_forget(self, prof: dict):
        self._clear_confirm()
        p_name = str(prof.get("name") or "")
        p_id = str(prof.get("id") or "")
        bar, cancel = inline_confirm_bar(
            tr(f"Forget saved profile “{p_name}”?", f"确认忘记已保存的网络“{p_name}”？"),
            tr("Forget", "确认忘记"),
            lambda: self._do_forget(p_id),
            self._clear_confirm,
        )
        self.confirm_slot.add(bar)
        self.confirm_slot.set_no_show_all(False)
        self.confirm_slot.show_all()
        self.confirm_slot.set_no_show_all(True)
        cancel.grab_focus()

    def _do_forget(self, uuid: str):
        self._clear_confirm()
        if not uuid:
            return
        self._gate.invalidate()
        self.panel.work(lambda: backend.forget_profile(uuid), lambda _: self.refresh(),
                        lambda err: self._set_notice(str(err)), commit=True)

    def _on_hotspot(self, *_):
        target = not self._hotspot_active
        self._gate.invalidate()
        set_widgets_sensitive((self.hotspot_btn,), False)
        self._set_notice(tr("Updating hotspot…", "正在切换个人热点…"))

        def done(info):
            self._hotspot_info = info if (isinstance(info, dict) and info.get("active")) else None
            set_widgets_sensitive((self.hotspot_btn,), True)
            self.refresh()

        def failed(err):
            set_widgets_sensitive((self.hotspot_btn,), True)
            self._set_notice(str(err))

        self.panel.work(lambda: backend.toggle_hotspot(target), done, failed, commit=True)
