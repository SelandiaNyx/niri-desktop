"""Security, UFW Firewall, Microphone Kill-Switch & Account Settings."""
from __future__ import annotations

import shutil
import subprocess

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk

from _panel_runtime import (
    AsyncGate,
    clear_container,
    guarded,
    set_badge,
    set_widgets_sensitive,
    widget_alive,
)
from control_widgets import (
    data_row,
    inline_confirm_bar,
    pack,
    setting_row,
    status_badge,
    style,
    wrap_label,
)
from i18n import tr
from omni_ui import (
    SubtabBar,
    bento_card,
    omni_switch,
)
import security_backend as backend


def probe_docker_ufw_caveat(ufw: dict | None = None) -> dict:
    """Detect whether both Docker and UFW are installed/active so DOCKER-USER guidance is shown."""
    ufw_data = ufw or {}
    ufw_installed = bool(ufw_data.get("installed"))
    ufw_active = bool(ufw_data.get("active"))
    docker_installed = bool(ufw_data.get("docker_installed")) or bool(shutil.which("docker"))
    docker_active = bool(ufw_data.get("docker_active"))
    if not docker_active and docker_installed and shutil.which("systemctl"):
        for unit in ("docker.service", "docker.socket"):
            try:
                res = subprocess.run(["systemctl", "is-active", unit], capture_output=True, text=True, timeout=3)
                if (res.stdout or "").strip() == "active":
                    docker_active = True
                    break
            except (OSError, subprocess.SubprocessError):
                break
    return {
        "show": bool(ufw_installed and (docker_installed or docker_active)),
        "docker_installed": docker_installed,
        "docker_active": docker_active,
        "ufw_installed": ufw_installed,
        "ufw_active": ufw_active,
    }


class SecurityPage(Gtk.Box):
    SUBTABS = (
        ("firewall", "UFW Firewall", "UFW 防火墙与端口"),
        ("privacy", "Microphone Privacy", "麦克风隐私开关"),
        ("identity", "Account & Keyring", "账户与密钥环"),
    )

    def __init__(self, panel):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self.panel = panel
        self.busy = False
        self._guard = False
        self._gate = AsyncGate()
        self.connect("destroy", lambda *_: self.suspend())
        wide = getattr(panel, "panel_width", 1200) >= 1020

        # Missing packages are auto-detected inline inside each feature card.
        self.subtabs = SubtabBar(self.SUBTABS, lambda k: self.stack.set_visible_child_name(k))
        pack(self, self.subtabs)

        self.notice = pack(self, wrap_label("", "hint"))
        self.notice.set_no_show_all(True)
        self.confirm_slot = pack(self, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        self.confirm_slot.set_no_show_all(True)

        self.stack = Gtk.Stack()
        self.stack.set_hhomogeneous(False)
        self.stack.set_vhomogeneous(False)
        self.stack.set_transition_type(Gtk.StackTransitionType.CROSSFADE)
        self.stack.set_transition_duration(120)

        self.stack.add_named(self._build_firewall(), "firewall")
        self.stack.add_named(self._build_privacy(wide), "privacy")
        self.stack.add_named(self._build_identity(wide), "identity")
        pack(self, self.stack, True)

    def _build_firewall(self) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self.fw_badge = status_badge(tr("Checking…", "检测中…"), "info")
        fw_card = bento_card(tr("UFW FIREWALL", "UFW 防火墙"),
                             tr("Toggle firewall, inspect default policy & allow/deny ports", "实时开关防火墙、放行或封禁端口（Polkit 授权）"),
                             icon_name="security-high-symbolic", live=True, header_extra=self.fw_badge)

        self.fw_switch = Gtk.Switch()
        self.fw_switch.connect("state-set", self._on_fw_toggle)
        pack(fw_card, setting_row(tr("Enable firewall", "启用防火墙"), self.fw_switch,
                                  tr("Requires Polkit administrator confirmation", "切换开关或增删规则时会请求管理员授权")))

        auth_row = pack(fw_card, Gtk.Box(spacing=8))
        self.unlock_btn = style(Gtk.Button(label=tr("Load detailed rules (Polkit)", "授权读取详细规则")), "small-button")
        self.unlock_btn.connect("clicked", lambda _: self.refresh(privileged=True))
        ref_btn = style(Gtk.Button(label=tr("Refresh", "刷新")), "small-button")
        ref_btn.connect("clicked", lambda _: self.refresh(privileged=False))
        pack(auth_row, self.unlock_btn, True)
        pack(auth_row, ref_btn)

        add_row = pack(fw_card, Gtk.Box(spacing=6))
        self.rule_action = Gtk.ComboBoxText()
        self.rule_action.append("allow", tr("Allow", "放行"))
        self.rule_action.append("deny", tr("Deny", "拒绝"))
        self.rule_action.set_active_id("allow")
        self.port_entry = Gtk.Entry()
        self.port_entry.set_placeholder_text(tr("Port (e.g. 22/tcp or 8080)", "端口（如 22/tcp 或 8080）"))
        self.add_btn = style(Gtk.Button(label=tr("Add rule", "添加规则")), "accent-button")
        self.add_btn.connect("clicked", lambda _: self._add_rule())
        pack(add_row, self.rule_action)
        pack(add_row, self.port_entry, True)
        pack(add_row, self.add_btn)

        self.fw_policy_label = pack(fw_card, wrap_label("", "hint"))
        self.docker_caveat_box = pack(fw_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4))
        self.docker_caveat_box.set_no_show_all(True)
        self.docker_caveat_box.hide()
        self.rules_box = pack(fw_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        pack(page, fw_card)
        return page

    def _build_privacy(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        kill = bento_card(tr("HARDWARE PRIVACY KILL SWITCH", "麦克风硬件隐私总开关"),
                          tr("Immediately mute default PipeWire audio input globally via WirePlumber",
                             "通过 WirePlumber 立即全局静音麦克风采集"),
                          icon_name="microphone-sensitivity-muted-symbolic", live=True, requires=("wireplumber",))
        pack(kill, omni_switch(self.panel, "security.kill_mic", tr("Block microphone globally", "全局静音麦克风采集"))[0])
        pack(page, kill)
        return page

    def _build_identity(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        acc_card = bento_card(tr("ACCOUNT, GROUPS & HOSTNAME", "当前账户、权限组与主机名"),
                              icon_name="avatar-default-symbolic", live=True)
        self.account_box = pack(acc_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        host_row = pack(acc_card, Gtk.Box(spacing=8))
        self.host_entry = pack(host_row, Gtk.Entry(), True)
        self.host_entry.set_placeholder_text(tr("Hostname", "主机名"))
        self.host_btn = style(Gtk.Button(label=tr("Rename host", "修改主机名")), "small-button")
        self.host_btn.connect("clicked", lambda _: self._rename_host())
        pack(host_row, self.host_btn)
        pw_btn = style(Gtk.Button(label=tr("Change account password…", "修改当前账户密码…")), "small-button")
        pw_btn.connect("clicked", lambda _: self.panel.launch_external([self.panel.desktop_script(), "password"]))
        pack(acc_card, pw_btn)
        pack(page, acc_card)
        return page

    def select_subtab(self, key: str | None):
        if key:
            self.subtabs.select(key, notify=True)

    def cycle_subtab(self, delta: int):
        self.subtabs.cycle(delta)

    def _set_notice(self, message: str):
        self.notice.set_text(message)
        self.notice.set_visible(bool(message))

    def _clear_confirm(self):
        clear_container(self.confirm_slot)
        self.confirm_slot.hide()

    def suspend(self):
        self._gate.invalidate()
        self.busy = False

    def refresh(self, *, privileged: bool = False):
        token = self._gate.next()
        self.busy = True
        if privileged:
            set_widgets_sensitive((self.unlock_btn,), False)
        self._set_notice(tr("Reading security and firewall state…", "正在读取防火墙与账户状态…"))

        def read():
            ufw = backend.read_ufw(privileged=privileged)
            acc = backend.read_account_state()
            caveat = probe_docker_ufw_caveat(ufw)
            return ufw, acc, caveat

        def _done(payload):
            if not self._gate.is_current(token) or not widget_alive(self, self.panel):
                return
            self._render(payload)

        def _failed(err):
            if not self._gate.is_current(token) or not widget_alive(self, self.panel):
                return
            self._failed(err)

        self.panel.work(read, _done, _failed)

    def _failed(self, err):
        self.busy = False
        set_widgets_sensitive((self.unlock_btn,), True)
        self._set_notice(str(err))

    def _render(self, payload):
        if len(payload) == 3:
            ufw, acc, caveat = payload
        else:
            ufw, acc = payload
            caveat = probe_docker_ufw_caveat(ufw)
        ufw = ufw if isinstance(ufw, dict) else {}
        acc = acc if isinstance(acc, dict) else {}
        caveat = caveat if isinstance(caveat, dict) else {}
        self.busy = False
        set_widgets_sensitive((self.unlock_btn,), True)
        self._set_notice("")

        clear_container(self.docker_caveat_box)
        if caveat.get("show"):
            state_tag = (
                tr("Docker + UFW active", "Docker 与 UFW 均已启用")
                if (caveat.get("docker_active") and caveat.get("ufw_active"))
                else tr("Docker + UFW caveat", "Docker 与 UFW 共存提示")
            )
            pack(self.docker_caveat_box, data_row(
                wrap_label(tr("Docker iptables / DOCKER-USER note", "Docker 转发与 DOCKER-USER 链提示"), "control-label"),
                status_badge(state_tag, "warn"),
            ))
            pack(self.docker_caveat_box, wrap_label(
                tr("Docker inserts its own iptables/nftables forwarding rules so published ports (-p) bypass UFW INPUT rules. Bind local containers to 127.0.0.1 or add ingress filters in the DOCKER-USER chain.",
                   "Docker 会直接写入防火墙转发规则，映射端口可能绕过 UFW 入站限制；建议本地容器仅绑定 127.0.0.1，或在 DOCKER-USER 链中添加过滤规则。"),
                "hint",
            ))
            self.docker_caveat_box.set_no_show_all(False)
            self.docker_caveat_box.show_all()
        else:
            self.docker_caveat_box.set_no_show_all(True)
            self.docker_caveat_box.hide()

        installed = bool(ufw.get("installed"))
        active = bool(ufw.get("active"))
        needs_auth = bool(ufw.get("needs_auth"))
        with guarded(self, "_guard"):
            self.fw_switch.set_sensitive(installed)
            self.fw_switch.set_active(active)
            self.fw_switch.set_state(active)

        if not installed:
            set_badge(self.fw_badge, tr("Not installed", "未安装"), "warn")
        elif active:
            set_badge(self.fw_badge, tr("Active", "已启用"), "ok")
        else:
            set_badge(self.fw_badge, tr("Inactive", "未启用"), "warn")

        self.unlock_btn.set_visible(bool(installed and needs_auth))
        default_in = ufw.get("default_in") or ""
        default_out = ufw.get("default_out") or ""
        if default_in or default_out:
            self.fw_policy_label.set_text(
                tr(f"Default policy: incoming {default_in} · outgoing {default_out}",
                   f"默认策略：入站 {default_in} · 出站 {default_out}")
            )
        elif needs_auth:
            self.fw_policy_label.set_text(
                tr("UFW rules require administrator permission to read. Click 'Load detailed rules' above.",
                   "读取 UFW 规则列表需要管理员授权，可点击上方「授权读取详细规则」。")
            )
        else:
            self.fw_policy_label.set_text("")

        clear_container(self.rules_box)
        for rule in (ufw.get("rules") or []):
            if not isinstance(rule, dict):
                continue
            r_num = str(rule.get("num") or "")
            r_to = str(rule.get("to") or "")
            r_dir = str(rule.get("direction") or "")
            r_act = str(rule.get("action") or "")
            r_src = str(rule.get("source") or "")
            col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=1)
            col._row_expand = True
            pack(col, wrap_label(f"#{r_num}  {r_to}  ({r_dir})", "control-label"))
            pack(col, wrap_label(f"{r_act} · {r_src}", "hint"))
            del_btn = style(Gtk.Button(label="×"), "flat")
            del_btn.set_tooltip_text(tr("Delete rule", "删除规则"))
            del_btn.connect("clicked", lambda _b, r=rule: self._ask_delete_rule(r))
            pack(self.rules_box, data_row(
                col,
                status_badge(r_act, "ok" if r_act == "ALLOW" else "err"),
                del_btn,
            ))
        self.rules_box.show_all()

        clear_container(self.account_box)
        is_admin = bool(acc.get("is_admin"))
        pack(self.account_box, data_row(
            wrap_label(f"{acc.get('full_name') or acc.get('user') or ''} ({acc.get('user') or ''} · UID {acc.get('uid', '')})", "control-label"),
            status_badge(tr("Administrator", "管理员") if is_admin else tr("Standard", "普通用户"),
                         "ok" if is_admin else "info"),
        ))
        groups = [str(g) for g in (acc.get("groups") or [])]
        pack(self.account_box, data_row(
            wrap_label(tr("Groups", "所属权限组"), "hint"),
            wrap_label(", ".join(groups) or "—", "control-label"),
        ))
        polkit_on = bool(acc.get("polkit_running"))
        pack(self.account_box, data_row(
            wrap_label(tr("Polkit authentication agent", "Polkit 授权代理"), "control-label"),
            status_badge(tr("Active", "运行中") if polkit_on else tr("Offline", "未运行"),
                         "ok" if polkit_on else "warn"),
        ))
        keyring_on = bool(acc.get("keyring_running"))
        pack(self.account_box, data_row(
            wrap_label(tr("GNOME Keyring daemon", "密钥环守护"), "control-label"),
            status_badge(tr("Active", "运行中") if keyring_on else tr("Offline", "未运行"),
                         "ok" if keyring_on else "warn"),
        ))
        if not self.host_entry.has_focus():
            self.host_entry.set_text(str(acc.get("hostname") or ""))
        self.account_box.show_all()

    def _on_fw_toggle(self, _switch, state):
        if self._guard:
            return False
        self._gate.invalidate()
        set_widgets_sensitive((self.fw_switch,), False)
        self._set_notice(tr("Updating UFW firewall…", "正在切换防火墙状态…"))
        self.panel.work(
            lambda: backend.set_ufw_enabled(bool(state)),
            lambda _: (self.panel.feedback(tr("Firewall updated", "防火墙状态已更新")), self.refresh(privileged=True)),
            lambda err: (set_widgets_sensitive((self.fw_switch,), True), self._set_notice(str(err)), self.refresh(privileged=False)),
            commit=True,
        )
        return True

    def _add_rule(self):
        spec = self.port_entry.get_text().strip()
        action = self.rule_action.get_active_id() or "allow"
        if not spec:
            self._set_notice(tr("Enter a port such as 22/tcp or 8080.", "请先输入端口号，如 22/tcp 或 8080。"))
            return
        self._gate.invalidate()
        set_widgets_sensitive((self.add_btn,), False)
        self._set_notice(tr("Adding firewall rule…", "正在添加防火墙规则…"))
        self.panel.work(
            lambda: backend.add_ufw_rule(action, spec),
            lambda _: (set_widgets_sensitive((self.add_btn,), True), self.port_entry.set_text(""), self.refresh(privileged=True)),
            lambda err: (set_widgets_sensitive((self.add_btn,), True), self._set_notice(str(err))),
            commit=True,
        )

    def _ask_delete_rule(self, rule: dict):
        self._clear_confirm()
        r_num = str(rule.get("num") or "")
        r_act = str(rule.get("action") or "")
        r_to = str(rule.get("to") or "")
        bar, cancel = inline_confirm_bar(
            tr(f"Delete UFW rule #{r_num} ({r_act} {r_to})?",
               f"确认删除防火墙规则 #{r_num}（{r_act} {r_to}）？"),
            tr("Delete rule", "确认删除"),
            lambda: self._do_delete_rule(r_num),
            self._clear_confirm,
        )
        self.confirm_slot.add(bar)
        self.confirm_slot.set_no_show_all(False)
        self.confirm_slot.show_all()
        self.confirm_slot.set_no_show_all(True)
        cancel.grab_focus()

    def _do_delete_rule(self, num: str):
        self._clear_confirm()
        if not num:
            return
        self._gate.invalidate()
        self.panel.work(lambda: backend.delete_ufw_rule(num), lambda _: self.refresh(privileged=True),
                        lambda err: self._set_notice(str(err)), commit=True)

    def _rename_host(self):
        name = self.host_entry.get_text().strip()
        if not name:
            return
        self._gate.invalidate()
        set_widgets_sensitive((self.host_btn,), False)
        self._set_notice(tr("Updating hostname…", "正在修改主机名…"))
        self.panel.work(
            lambda: backend.rename_hostname(name),
            lambda _: (set_widgets_sensitive((self.host_btn,), True), self.panel.feedback(tr(f"Hostname changed to {name}", f"主机名已更新为 {name}")), self.refresh()),
            lambda err: (set_widgets_sensitive((self.host_btn,), True), self._set_notice(str(err))),
            commit=True,
        )
