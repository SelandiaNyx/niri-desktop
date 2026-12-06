"""Virtualization (KVM/QEMU), Local AI Runtime (Ollama) & App Sandboxing."""
from __future__ import annotations

import grp
import os
from pathlib import Path
import pwd
import shutil
import subprocess

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk

from _panel_runtime import AsyncGate, clear_container, snapshot_changed, widget_alive
from control_widgets import card_grid, data_row, grid_add, pack, status_badge, wrap_label
from i18n import tr
from omni_ui import (
    SubtabBar,
    bento_card,
    omni_action_grid,
    omni_switch,
)


def _systemctl_flag(action: str, unit: str) -> bool:
    if not shutil.which("systemctl"):
        return False
    try:
        res = subprocess.run(["systemctl", action, unit], capture_output=True, text=True, timeout=4)
        out = (res.stdout or "").strip().lower()
        return out == ("active" if action == "is-active" else "enabled")
    except (OSError, subprocess.SubprocessError):
        return False


def probe_bubblewrap_state(*, userns_path: Path | None = None) -> dict:
    """Check both ``bwrap`` binary presence and ``kernel.unprivileged_userns_clone``."""
    bwrap_ok = bool(shutil.which("bwrap"))
    target = Path(userns_path) if userns_path is not None else Path("/proc/sys/kernel/unprivileged_userns_clone")
    sysctl_present = False
    userns_enabled = True
    raw_value = ""
    if target.is_file():
        sysctl_present = True
        try:
            raw_value = target.read_text(encoding="utf-8").strip()
            userns_enabled = raw_value == "1"
        except OSError:
            userns_enabled = False
    return {
        "bwrap_installed": bwrap_ok,
        "sysctl_present": sysctl_present,
        "userns_enabled": userns_enabled,
        "raw_value": raw_value,
        "ready": bwrap_ok and userns_enabled,
    }


def probe_libvirt_state() -> dict:
    """Inspect modular ``virtqemud.socket`` vs monolithic ``libvirtd.socket``, group & NAT deps."""
    uid = os.getuid()
    try:
        pw = pwd.getpwuid(uid)
        user, primary_gid = pw.pw_name, pw.pw_gid
    except KeyError:
        user, primary_gid = os.environ.get("USER", str(uid)), os.getgid()
    in_libvirt_group = False
    try:
        gr = grp.getgrnam("libvirt")
        in_libvirt_group = user in gr.gr_mem or primary_gid == gr.gr_gid or gr.gr_gid in os.getgroups()
    except KeyError:
        in_libvirt_group = False

    virtqemud_active = _systemctl_flag("is-active", "virtqemud.socket")
    virtqemud_enabled = _systemctl_flag("is-enabled", "virtqemud.socket")
    libvirtd_active = _systemctl_flag("is-active", "libvirtd.socket")
    libvirtd_enabled = _systemctl_flag("is-enabled", "libvirtd.socket")
    conflict = (virtqemud_active or virtqemud_enabled) and (libvirtd_active or libvirtd_enabled)
    dnsmasq_ok = bool(shutil.which("dnsmasq"))
    firewall_nat_ok = bool(shutil.which("nft") or shutil.which("iptables"))
    return {
        "user": user,
        "in_libvirt_group": in_libvirt_group,
        "virtqemud_active": virtqemud_active,
        "virtqemud_enabled": virtqemud_enabled,
        "libvirtd_active": libvirtd_active,
        "libvirtd_enabled": libvirtd_enabled,
        "socket_conflict": conflict,
        "dnsmasq_installed": dnsmasq_ok,
        "nat_firewall_installed": firewall_nat_ok,
    }


class VirtualizationPage(Gtk.Box):
    SUBTABS = (
        ("kvm", "KVM / QEMU VMs", "KVM 虚拟机"),
        ("ai", "Local AI (Ollama)", "本地大模型引擎"),
        ("sandbox", "App Sandboxing", "应用权限沙盒"),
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

        self.stack.add_named(self._build_kvm(wide), "kvm")
        self.stack.add_named(self._build_ai(wide), "ai")
        self.stack.add_named(self._build_sandbox(wide), "sandbox")
        pack(self, self.stack, True)

    def _build_kvm(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))

        kvm = bento_card(tr("KVM / QEMU & LIBVIRT", "KVM 硬件虚拟化"),
                         tr("Prefers modular virtqemud.socket (Arch Wiki) via Polkit and launches Virt-Manager",
                            "通过 Polkit 控制模块化 virtqemud.socket（兼容 libvirtd.socket）并启动 Virt-Manager"),
                         icon_name="computer-symbolic", live=True, requires=("libvirt",))
        pack(kvm, omni_switch(self.panel, "vm.libvirt_autostart", tr("Enable Libvirt socket activation on boot", "开机自启 Libvirt 虚拟化守护"))[0])
        self.kvm_status_box = pack(kvm, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4))
        pack(kvm, wrap_label(
            tr("Arch Wiki notes: use modular virtqemud.socket (do not enable alongside legacy libvirtd.socket), join the libvirt group for non-root access, and install dnsmasq + iptables-nft for default NAT networking.",
               "Arch 规范提示：优先使用模块化 virtqemud.socket（切勿与旧版 libvirtd.socket 同时启用）；非 root 管理需加入 libvirt 组，默认 NAT 网络依赖 dnsmasq 与 iptables-nft。"),
            "hint",
        ))
        pack(kvm, omni_action_grid([
            (tr("Launch Virt-Manager", "启动 Virt-Manager"), "computer-symbolic",
             lambda: self.panel.launch_external(["virt-manager"]), ("virt-manager",)),
            (tr("Inspect Services", "查看 Libvirt 服务"), "preferences-system-symbolic",
             lambda: self.panel.select_control_tab("services")),
        ]))
        grid_add(grid, kvm, full_width=True)
        return page

    def _build_ai(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))

        eng = bento_card(tr("LOCAL OLLAMA LLM ENGINE", "Ollama 本地大模型推理引擎"),
                         tr("Controls ollama.service via Polkit & inspects local downloaded models",
                            "通过 Polkit 控制 ollama.service 并实时查看本地已下载模型"),
                         icon_name="system-search-symbolic", live=True, requires=("ollama",))
        pack(eng, omni_switch(self.panel, "vm.ollama_autostart", tr("Start Ollama local API on boot", "开机自启 Ollama 本地推理服务"))[0])
        pack(eng, omni_action_grid([
            (tr("Open AI Chat Sidebar", "打开 AI 助手侧栏"), "system-search-symbolic",
             lambda: self.panel.launch_external([self.panel.desktop_script(), "ai"])),
            (tr("Refresh Local Models", "刷新已下载模型"), "view-refresh-symbolic", self.refresh, ("ollama",)),
        ]))
        grid_add(grid, eng)

        models_card = bento_card(tr("LOCAL MODEL INVENTORY", "本机已拉取模型列表"),
                                 icon_name="folder-saved-search-symbolic", live=True)
        self.models_box = pack(models_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        grid_add(grid, models_card)
        return page

    def _build_sandbox(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        sb = bento_card(tr("APPLICATION SANDBOXING (BUBBLEWRAP)", "应用轻量沙盒隔离（Bubblewrap）"),
                        tr("Verifies bwrap and kernel.unprivileged_userns_clone for Steam Pressure Vessel & user-namespace sandboxes",
                           "检测 bwrap 与 kernel.unprivileged_userns_clone，确保 Steam 与桌面沙盒隔离正常就绪"),
                        icon_name="security-high-symbolic", live=True)
        self.sandbox_box = pack(sb, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4))
        self._render_sandbox(probe_bubblewrap_state())
        pack(page, sb)
        return page

    def _render_sandbox(self, st: dict):
        ready = bool(st.get("ready"))
        bwrap_ok = bool(st.get("bwrap_installed"))
        userns_ok = bool(st.get("userns_enabled", True))
        sysctl_present = bool(st.get("sysctl_present"))
        if not snapshot_changed(self.sandbox_box, (ready, bwrap_ok, userns_ok, sysctl_present)):
            return
        clear_container(self.sandbox_box)
        if ready:
            bwrap_badge = status_badge(tr("Ready", "已就绪"), "ok")
        elif bwrap_ok and not userns_ok:
            bwrap_badge = status_badge(tr("Blocked (userns disabled)", "受限（用户命名空间已禁用）"), "warn")
        else:
            bwrap_badge = status_badge(tr("Missing", "未安装"), "warn")
        pack(self.sandbox_box, data_row(
            wrap_label("Bubblewrap (bwrap)", "control-label"),
            bwrap_badge,
        ))
        if sysctl_present:
            un_lbl = tr("Enabled (1)", "已允许（1）") if userns_ok else tr("Disabled (0)", "已禁用（0）")
            un_kind = "ok" if userns_ok else "warn"
        else:
            un_lbl = tr("Kernel default (allowed)", "内核默认允许")
            un_kind = "ok"
        pack(self.sandbox_box, data_row(
            wrap_label("kernel.unprivileged_userns_clone", "control-label"),
            status_badge(un_lbl, un_kind),
        ))
        if not userns_ok:
            pack(self.sandbox_box, wrap_label(
                tr("Enable unprivileged user namespaces (kernel.unprivileged_userns_clone=1) so Bubblewrap and Steam sandboxes can run.",
                   "需开启内核参数 kernel.unprivileged_userns_clone=1，Bubblewrap 与 Steam 容器沙盒才可正常工作。"),
                "hint",
            ))
        self.sandbox_box.show_all()

    def _render_kvm(self, st: dict):
        conflict = bool(st.get("socket_conflict"))
        vq = bool(st.get("virtqemud_active") or st.get("virtqemud_enabled"))
        ld = bool(st.get("libvirtd_active") or st.get("libvirtd_enabled"))
        in_grp = bool(st.get("in_libvirt_group"))
        nat_ready = bool(st.get("dnsmasq_installed") and st.get("nat_firewall_installed"))
        if not snapshot_changed(self.kvm_status_box, (conflict, vq, ld, in_grp, nat_ready)):
            return
        clear_container(self.kvm_status_box)
        if conflict:
            sock_lbl, sock_kind = tr("Conflict (both virtqemud & libvirtd)", "冲突（virtqemud 与 libvirtd 同时启用）"), "warn"
        elif vq:
            sock_lbl, sock_kind = tr("Modular virtqemud.socket", "模块化 virtqemud.socket"), "ok"
        elif ld:
            sock_lbl, sock_kind = tr("Legacy libvirtd.socket", "传统 libvirtd.socket"), "info"
        else:
            sock_lbl, sock_kind = tr("Inactive", "未启用"), "info"
        pack(self.kvm_status_box, data_row(
            wrap_label(tr("Libvirt daemon socket", "Libvirt 套接字模式"), "control-label"),
            status_badge(sock_lbl, sock_kind),
        ))
        pack(self.kvm_status_box, data_row(
            wrap_label(tr("User libvirt group", "当前用户 libvirt 组"), "control-label"),
            status_badge(
                tr("Member", "已加入") if in_grp else tr("Not in group", "未加入"),
                "ok" if in_grp else "info",
            ),
        ))
        pack(self.kvm_status_box, data_row(
            wrap_label(tr("Default NAT deps (dnsmasq + nft/iptables)", "默认 NAT 依赖（dnsmasq 与防火墙）"), "control-label"),
            status_badge(tr("Installed", "已就绪") if nat_ready else tr("Optional missing", "部分缺失"), "ok" if nat_ready else "info"),
        ))
        self.kvm_status_box.show_all()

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
            kvm = probe_libvirt_state()
            sandbox = probe_bubblewrap_state()
            if not shutil.which("ollama"):
                models = None
            else:
                try:
                    res = subprocess.run(["ollama", "list"], capture_output=True, text=True, timeout=4)
                    models = [ln.strip() for ln in res.stdout.splitlines()[1:] if ln.strip()] if res.returncode == 0 else []
                except (OSError, subprocess.SubprocessError):
                    models = []
            return kvm, sandbox, models

        def _done(payload):
            if not self._gate.is_current(token) or not widget_alive(self, self.panel):
                return
            self._render_all(payload)

        self.panel.work(probe_all, _done)

    def _render_all(self, payload):
        kvm, sandbox, models = payload
        self._render_kvm(kvm if isinstance(kvm, dict) else {})
        self._render_sandbox(sandbox if isinstance(sandbox, dict) else {})
        self._render_models(models)

    def _render_models(self, models):
        snap = None if models is None else tuple(str(ln) for ln in models[:16])
        if not snapshot_changed(self.models_box, snap):
            return
        clear_container(self.models_box)
        if snap is None:
            pack(self.models_box, wrap_label(tr("Ollama is not installed. Use the install button in the Ollama card to install it.",
                                                "本机未安装 Ollama，可点击左侧卡片内的安装按钮进行安装。"), "hint"))
        elif not snap:
            pack(self.models_box, wrap_label(tr("Ollama installed; no local models downloaded yet (or daemon stopped).",
                                                "Ollama 已安装，当前未检测到本地模型或服务未启动。"), "hint"))
        else:
            for ln in snap:
                pack(self.models_box, data_row(wrap_label(ln, "control-label"), status_badge("LLM", "ok")))
        self.models_box.show_all()
