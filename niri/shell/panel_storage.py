"""Storage and peripherals page: disks/mounts, TRIM, SMART/firmware, USB, PCI, and CUPS printers."""
from __future__ import annotations

import shutil

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk

from _panel_runtime import (
    AsyncGate,
    clear_container,
    set_widgets_sensitive,
    snapshot_changed,
    widget_alive,
)
from control_widgets import (
    card_grid,
    data_row,
    grid_add,
    icon,
    pack,
    status_badge,
    style,
    wrap_label,
)
from i18n import tr
from metrics import format_bytes
from omni_ui import (
    SubtabBar,
    bento_card,
    omni_action_grid,
    omni_switch,
    run_terminal_command,
)
import storage_backend as backend

PROTECTED_MOUNTPOINTS: frozenset[str] = frozenset({
    "/",
    "/boot",
    "/boot/efi",
    "/efi",
    "/home",
    "/var",
    "/usr",
    "/.snapshots",
    "/var/log",
    "/var/cache",
    "/var/cache/pacman/pkg",
})

_NON_MOUNTABLE_FSTYPES: frozenset[str] = frozenset({
    "swap",
    "crypto_LUKS",
    "LVM2_member",
    "linux_raid_member",
})

FWUPD_CHECK_CMD: tuple[str, ...] = (
    "bash",
    "-c",
    (
        "fwupdmgr refresh; rc=$?; "
        "if [ $rc -ne 0 ] && [ $rc -ne 2 ]; then exit $rc; fi; "
        "fwupdmgr get-updates; rc=$?; "
        "if [ $rc -eq 2 ]; then echo 'Firmware is up to date (no updates available).'; exit 0; fi; "
        "exit $rc"
    ),
)


def is_protected_mountpoint(mountpoints: str | list[str] | tuple[str, ...] | None) -> bool:
    """Return True if any mountpoint in ``mountpoints`` is a protected system path."""
    if not mountpoints:
        return False
    items = [mountpoints] if isinstance(mountpoints, str) else list(mountpoints)
    for mp in items:
        if not mp or not str(mp).startswith("/"):
            continue
        norm = str(mp).rstrip("/") or "/"
        if norm in PROTECTED_MOUNTPOINTS:
            return True
    return False


class StoragePage(Gtk.Box):
    SUBTABS = (
        ("disks", "Disks & Mounts", "磁盘与挂载"),
        ("health", "SMART & TRIM", "健康检查与 TRIM"),
        ("peripherals", "USB, PCI & Printers", "USB、PCI 与打印机"),
    )

    def __init__(self, panel):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self.panel = panel
        self.busy = False
        self._gate = AsyncGate()
        self.connect("destroy", lambda *_: self.suspend())
        wide = getattr(panel, "panel_width", 1200) >= 1020

        # Missing packages are auto-detected inline inside each feature card.
        self.subtabs = SubtabBar(self.SUBTABS, lambda k: self.stack.set_visible_child_name(k))
        pack(self, self.subtabs)

        top = pack(self, Gtk.Box(spacing=8))
        self.notice = pack(top, wrap_label("", "hint"), True)
        refresh_btn = style(Gtk.Button(label=tr("Refresh devices", "刷新全部设备")), "small-button")
        refresh_btn.connect("clicked", lambda _: self.refresh())
        pack(top, refresh_btn)

        self.stack = Gtk.Stack()
        self.stack.set_hhomogeneous(False)
        self.stack.set_vhomogeneous(False)
        self.stack.set_transition_type(Gtk.StackTransitionType.CROSSFADE)
        self.stack.set_transition_duration(120)

        self.stack.add_named(self._build_disks(), "disks")
        self.stack.add_named(self._build_health(wide), "health")
        self.stack.add_named(self._build_peripherals(wide), "peripherals")
        pack(self, self.stack, True)

    def _build_disks(self) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        extra_btn = None
        if shutil.which("gnome-disks"):
            extra_btn = style(Gtk.Button(label=tr("GNOME Disks…", "打开磁盘工具…")), "small-button")
            extra_btn.connect("clicked", lambda _: self.panel.launch_external(["gnome-disks"]))
        disks_card = bento_card(tr("DISKS & PARTITIONS", "磁盘与分区挂载"),
                                tr("Mount, unmount, or safely eject local and removable partitions via udisks2",
                                   "通过 udisks2 挂载、卸载或安全弹出本地与移动存储分区"),
                                icon_name="drive-harddisk-symbolic", live=True, header_extra=extra_btn)
        self.disks_box = pack(disks_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8))
        pack(page, disks_card)
        return page

    def _build_health(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))

        opt = bento_card(tr("SSD TRIM & BTRFS ASYNC DISCARD", "固态硬盘 TRIM 与 Btrfs 异步回收"),
                         tr("Controls systemd fstrim.timer via Polkit and inspects /proc/mounts for Btrfs discard=async",
                            "通过 Polkit 控制 fstrim.timer，并检查 /proc/mounts 中的 Btrfs 异步 discard=async 状态"),
                         icon_name="drive-harddisk-symbolic", live=True)
        self.trim_status_box = pack(opt, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4))
        pack(opt, omni_switch(self.panel, "storage.fstrim_timer", tr("Weekly SSD TRIM (fstrim.timer)", "启用每周自动 TRIM（fstrim.timer）"))[0])
        grid_add(grid, opt)

        smart = bento_card(tr("S.M.A.R.T. & LVFS FIRMWARE", "硬盘 S.M.A.R.T. 与固件更新"),
                           tr("Open GNOME Disks for SMART diagnostics/benchmarks or refresh and check firmware updates with fwupdmgr",
                              "使用磁盘工具查看 S.M.A.R.T. 状态与测速，或通过 fwupdmgr 刷新并检查固件更新"),
                           icon_name="emblem-system-symbolic", live=True, requires=("gnome-disk-utility", "fwupd"), any_of=True)
        pack(smart, wrap_label(tr("Inspect NVMe/SATA health in GNOME Disks or refresh LVFS metadata and check updates with fwupdmgr.",
                                  "可通过磁盘工具检查硬盘健康状态，或在终端通过 fwupdmgr 刷新元数据并检查固件更新。"), "hint"))
        pack(smart, omni_action_grid([
            (tr("Open GNOME Disks", "打开磁盘工具（SMART）"), "drive-harddisk-symbolic",
             lambda: self.panel.launch_external(["gnome-disks"]), ("gnome-disk-utility",)),
            (tr("Check LVFS Firmware", "检查固件更新"), "software-update-available-symbolic",
             lambda: self.panel.launch_external(run_terminal_command(list(FWUPD_CHECK_CMD),
                                                                     title=tr("LVFS Firmware Check", "LVFS 固件检查"))),
             ("fwupd",)),
        ]))
        grid_add(grid, smart)
        return page

    def _build_peripherals(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))

        usb_card = bento_card(tr("USB PERIPHERALS", "USB 外设列表"), icon_name="drive-removable-media-symbolic", live=True)
        self.usb_box = pack(usb_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        grid_add(grid, usb_card)

        right = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        pci_card = bento_card(tr("PCI HARDWARE BUS", "PCI 硬件总线"), icon_name="computer-symbolic", live=True)
        self.pci_box = pack(pci_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        pack(right, pci_card)

        print_card = bento_card(tr("PRINTERS (CUPS)", "打印机服务（CUPS）"), icon_name="printer-symbolic", live=True)
        self.printer_box = pack(print_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        pack(right, print_card)
        grid_add(grid, right)
        return page

    def select_subtab(self, key: str | None):
        if key:
            self.subtabs.select(key, notify=True)

    def cycle_subtab(self, delta: int):
        self.subtabs.cycle(delta)

    def suspend(self):
        self._gate.invalidate()
        self.busy = False

    def refresh(self):
        token = self._gate.next()
        self.busy = True
        self.notice.set_text(tr("Scanning storage and peripherals…", "正在扫描磁盘与外设…"))

        def _on_done(state):
            if not self._gate.is_current(token) or not widget_alive(self, self.panel):
                return
            self._done(state if isinstance(state, dict) else {})

        def _on_failed(err):
            if not self._gate.is_current(token) or not widget_alive(self, self.panel):
                return
            self._failed(err)

        self.panel.work(backend.read_state, _on_done, _on_failed)

    def _failed(self, err):
        self.busy = False
        self.notice.set_text(str(err))

    def _done(self, state: dict):
        self.busy = False
        self.notice.set_text("")
        safe = state if isinstance(state, dict) else {}
        udisks_ok = bool(safe.get("udisks_available", False))
        self._render_trim(safe.get("trim") or {})
        self._render_disks(safe.get("disks") or [], udisks_ok)
        self._render_usb(safe.get("usb") or [])
        self._render_pci(safe.get("pci") or [])
        self._render_printers(safe.get("printers") or {})

    def _render_trim(self, trim: dict):
        btrfs_async = bool(trim.get("btrfs_discard_async"))
        n_devs = len(trim.get("btrfs_async_devices") or [])
        n_mps = len(trim.get("btrfs_async_mounts") or [])
        fstrim_on = bool(trim.get("fstrim_timer_active") or trim.get("fstrim_timer_enabled"))
        if not snapshot_changed(self.trim_status_box, (btrfs_async, n_devs, n_mps, fstrim_on)):
            return
        clear_container(self.trim_status_box)
        if btrfs_async:
            pack(self.trim_status_box, data_row(
                wrap_label(tr("Btrfs async TRIM (discard=async)", "Btrfs 异步回收（discard=async）"), "control-label"),
                status_badge(
                    tr("Active ({n} mounts)", "已启用（{n} 个挂载点）").format(n=n_mps or n_devs),
                    "ok",
                ),
            ))
            if fstrim_on:
                pack(self.trim_status_box, wrap_label(
                    tr("Both Btrfs discard=async and fstrim.timer are enabled. Arch Wiki recommends using one method to avoid duplicate SSD TRIM.",
                       "检测到 Btrfs 异步 discard=async 与 fstrim.timer 同时启用；按 Arch 建议二者选其一即可，避免重复执行 TRIM。"),
                    "hint",
                ))
            else:
                pack(self.trim_status_box, wrap_label(
                    tr("Btrfs discard=async trims freed extents continuously; weekly fstrim.timer is optional unless you have non-Btrfs SSD partitions.",
                       "Btrfs 已持续异步回收空闲块；如无其他非 Btrfs 固态分区，无需额外开启每周 fstrim.timer。"),
                    "hint",
                ))
        else:
            pack(self.trim_status_box, data_row(
                wrap_label(tr("Btrfs async TRIM (discard=async)", "Btrfs 异步回收（discard=async）"), "control-label"),
                status_badge(tr("Not detected", "未检测到"), "info"),
            ))
        self.trim_status_box.show_all()

    def _render_disks(self, disks: list[dict], udisks_ok: bool):
        safe_disks = [d for d in disks if isinstance(d, dict)]
        snap = (
            udisks_ok,
            tuple(
                (
                    bool(d.get("removable")),
                    str(d.get("model") or ""),
                    str(d.get("path") or ""),
                    d.get("size", 0),
                    str(d.get("tran") or ""),
                    tuple(
                        (
                            str(p.get("path") or ""),
                            str(p.get("label") or ""),
                            str(p.get("fstype") or ""),
                            p.get("size", 0),
                            tuple(str(m) for m in (p.get("mountpoints") or ([p["mountpoint"]] if p.get("mountpoint") else []))),
                            p.get("percent"),
                            p.get("used"),
                            p.get("total"),
                            bool(p.get("removable")),
                        )
                        for p in (d.get("partitions") or [])
                        if isinstance(p, dict)
                    ),
                )
                for d in safe_disks
            ),
        )
        if not snapshot_changed(self.disks_box, snap):
            return
        clear_container(self.disks_box)
        if not safe_disks:
            pack(self.disks_box, wrap_label(tr("No block storage detected.", "未检测到块存储设备。"), "hint"))
        for disk in safe_disks:
            removable = bool(disk.get("removable"))
            tran = str(disk.get("tran") or "")
            header = Gtk.Box(spacing=8)
            pack(header, icon("drive-removable-media-symbolic" if removable else "drive-harddisk-symbolic", 18))
            pack(header, wrap_label(f"{disk.get('model') or ''}  ({disk.get('path') or ''})", "control-label"), True)
            tag = f"{format_bytes(disk.get('size') or 0)}" + (f" · {tran}" if tran else "")
            pack(header, status_badge(tag, "warn" if removable else "info"))
            pack(self.disks_box, header)

            for part in (disk.get("partitions") or []):
                if not isinstance(part, dict):
                    continue
                p_path = str(part.get("path") or "")
                p_label = str(part.get("label") or "")
                p_fstype = str(part.get("fstype") or "")
                p_removable = bool(part.get("removable"))
                col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=3)
                col._row_expand = True
                mps = [str(m) for m in (part.get("mountpoints") or ([part["mountpoint"]] if part.get("mountpoint") else [])) if m]
                real_mps = [m for m in mps if m.startswith("/")]
                title = p_path + (f" · {p_label}" if p_label else "")
                subtitle = f"{p_fstype or 'raw'} · {format_bytes(part.get('size') or 0)}"
                if real_mps:
                    shown_mps = ", ".join(real_mps[:3]) + (f" (+{len(real_mps) - 3})" if len(real_mps) > 3 else "")
                    subtitle += f" · {shown_mps}"
                elif mps:
                    subtitle += f" · {', '.join(mps)}"
                pack(col, wrap_label(title, "control-label"))
                sub_lbl = pack(col, wrap_label(subtitle, "hint"))
                if len(real_mps) > 3:
                    sub_lbl.set_tooltip_text("\n".join(real_mps))
                pct = part.get("percent")
                if pct is not None:
                    bar = style(Gtk.ProgressBar(), "metric-progress")
                    bar.set_fraction(max(0.0, min(1.0, float(pct) / 100.0)))
                    used = part.get("used")
                    total = part.get("total")
                    if used is not None and total is not None:
                        bar.set_tooltip_text(f"{format_bytes(used)} / {format_bytes(total)} ({pct}%)")
                    else:
                        bar.set_tooltip_text(f"{pct}%")
                    pack(col, bar)
                actions = Gtk.Box(spacing=6)
                if real_mps:
                    if not is_protected_mountpoint(real_mps):
                        um = style(Gtk.Button(label=tr("Eject", "安全弹出") if p_removable else tr("Unmount", "卸载")), "small-button")
                        um.set_sensitive(udisks_ok)
                        um.connect("clicked", lambda b, p=p_path, rem=p_removable: self._unmount(p, rem, b))
                        pack(actions, um)
                    else:
                        pack(actions, status_badge(tr("System", "系统卷"), "ok"))
                elif p_fstype and p_fstype not in _NON_MOUNTABLE_FSTYPES and not mps:
                    mt = style(Gtk.Button(label=tr("Mount", "挂载")), "small-button")
                    mt.set_sensitive(udisks_ok)
                    mt.connect("clicked", lambda b, p=p_path: self._mount(p, b))
                    pack(actions, mt)
                pack(self.disks_box, data_row(col, actions))
        self.disks_box.show_all()

    def _render_usb(self, usb: list[dict]):
        safe_usb = [u for u in usb if isinstance(u, dict)]
        snap = tuple((str(i.get("name") or ""), str(i.get("vendor") or ""), str(i.get("id") or "")) for i in safe_usb)
        if not snapshot_changed(self.usb_box, snap):
            return
        clear_container(self.usb_box)
        if not safe_usb:
            pack(self.usb_box, wrap_label(tr("No external USB devices detected.", "未检测到外部 USB 设备。"), "hint"))
        for name, vendor, dev_id in snap:
            col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=1)
            col._row_expand = True
            pack(col, wrap_label(name, "control-label"))
            sub = " · ".join(p for p in (vendor, dev_id) if p)
            if sub:
                pack(col, wrap_label(sub, "hint"))
            pack(self.usb_box, data_row(icon("drive-removable-media-symbolic", 16), col))
        self.usb_box.show_all()

    def _render_pci(self, pci: list[dict]):
        safe_pci = [d for d in pci if isinstance(d, dict)]
        snap = tuple((str(d.get("name") or ""), str(d.get("class") or ""), str(d.get("vendor") or "")) for d in safe_pci)
        if not snapshot_changed(self.pci_box, snap):
            return
        clear_container(self.pci_box)
        if not safe_pci:
            pack(self.pci_box, wrap_label(tr("PCI summary unavailable.", "无法读取 PCI 硬件信息。"), "hint"))
        for name, cls, vendor in snap:
            col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=1)
            col._row_expand = True
            pack(col, wrap_label(name, "control-label"))
            pack(col, wrap_label(f"{cls} · {vendor}", "hint"))
            pack(self.pci_box, data_row(col))
        self.pci_box.show_all()

    def _render_printers(self, pr: dict):
        avail = bool(pr.get("available"))
        running = bool(pr.get("running", True))
        items = tuple(str(x) for x in (pr.get("printers") or []))
        if not snapshot_changed(self.printer_box, (avail, running, items)):
            return
        clear_container(self.printer_box)
        if not avail:
            pack(self.printer_box, wrap_label(
                tr("CUPS printing service is not installed. Install the cups package to configure printers.",
                   "未安装 CUPS 打印服务，安装 cups 软件包后可在此查看已配置的打印机。"),
                "hint",
            ))
        elif not running:
            pack(self.printer_box, data_row(
                wrap_label(tr("CUPS daemon (cups.socket / cups.service)", "CUPS 打印服务状态（cups.socket）"), "control-label"),
                status_badge(tr("Stopped", "未启动"), "warn"),
            ))
            pack(self.printer_box, wrap_label(
                tr("CUPS is installed, but cups.socket and cups.service are stopped. Start or enable cups.socket to inspect printers.",
                   "已安装 CUPS，但 cups.socket 与 cups.service 当前未启动，启用后方可检测与管理打印机。"),
                "hint",
            ))
        elif not items:
            pack(self.printer_box, wrap_label(tr("CUPS is running; no printers configured yet.", "CUPS 运行中，当前尚未配置打印机。"), "hint"))
        else:
            for line in items:
                pack(self.printer_box, data_row(icon("printer-symbolic", 16), wrap_label(line, "control-label")))
        self.printer_box.show_all()

    def _mount(self, path: str, btn: Gtk.Widget | None = None):
        if not path:
            return
        self._gate.invalidate()
        set_widgets_sensitive((btn,), False)
        self.notice.set_text(tr(f"Mounting {path}…", f"正在挂载 {path}…"))
        self.panel.work(
            lambda: backend.mount_partition(path),
            lambda _: (set_widgets_sensitive((btn,), True), self.refresh()),
            lambda err: (set_widgets_sensitive((btn,), True), self.notice.set_text(str(err))),
            commit=True,
        )

    def _unmount(self, path: str, power_off: bool, btn: Gtk.Widget | None = None):
        if not path:
            return
        self._gate.invalidate()
        set_widgets_sensitive((btn,), False)
        self.notice.set_text(tr(f"Unmounting {path}…", f"正在卸载 {path}…"))
        self.panel.work(
            lambda: backend.unmount_partition(path, power_off=power_off),
            lambda _: (set_widgets_sensitive((btn,), True), self.refresh()),
            lambda err: (set_widgets_sensitive((btn,), True), self.notice.set_text(str(err))),
            commit=True,
        )
