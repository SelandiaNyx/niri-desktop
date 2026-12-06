"""Packages, Package Suites (Full / Base), Mirrors & Containers."""
from __future__ import annotations

import shutil

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk

from _panel_runtime import (
    AsyncGate,
    clear_container,
    copy_to_clipboard,
    set_widgets_sensitive,
    widget_alive,
)
from control_widgets import (
    card_grid,
    data_row,
    grid_add,
    inline_confirm_bar,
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
)
import package_docker_backend as backend
import software_deps


class PackagesPage(Gtk.Box):
    SUBTABS = (
        ("suites", "Package Suites", "软件套件（完整包/基础包）"),
        ("pacman", "Arch Packages & Mirrors", "Arch 软件更新与镜像"),
        ("containers", "Docker, Podman & Flatpak", "容器与沙盒应用"),
    )

    def __init__(self, panel):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self.panel = panel
        self.busy = False
        self._gate = AsyncGate()
        self._suites_gate = AsyncGate()
        self.suite_cards: dict[str, Gtk.Box] = {}
        self.suite_install_buttons: dict[str, Gtk.Button | None] = {}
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

        self.stack.add_named(self._build_suites(wide), "suites")
        self.stack.add_named(self._build_pacman(wide), "pacman")
        self.stack.add_named(self._build_containers(wide), "containers")
        pack(self, self.stack, True)

    def _build_suites(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        hdr = pack(page, Gtk.Box(spacing=8))
        pack(hdr, wrap_label(
            tr("Install the Base Essential Suite or the Full Recommended Desktop Suite covering all 25 Control Center pages (runs pacman -Syu and paru).",
               "可选择仅安装基础核心包，或安装覆盖全部 25 个控制中心页面的完整推荐套件（通过 pacman 与 paru 安全更新安装）。"),
            "hint",
        ), True)
        self.rescan_suites_btn = style(Gtk.Button(label=tr("Re-scan packages", "重新检测已装软件")), "small-button")
        self.rescan_suites_btn.connect("clicked", lambda _: self._refresh_suites_async())
        pack(hdr, self.rescan_suites_btn)

        self.hero_suites_grid = pack(page, card_grid(wide, 12))
        pack(page, wrap_label(tr("OPTIONAL FEATURE PACKS", "按需功能扩展包"), "section-title"))
        self.addon_suites_grid = pack(page, card_grid(wide, 12))
        self.render_suites()
        return page

    def render_suites(self, *, installed_pkgs: set[str] | None = None):
        for g in (self.hero_suites_grid, self.addon_suites_grid):
            for child in g.get_children():
                child.destroy()
            g._items = 0
        self.suite_cards.clear()
        self.suite_install_buttons.clear()

        pkgs = software_deps.installed_pacman_packages() if installed_pkgs is None else installed_pkgs

        def _make_suite_card(suite_id: str, *, hero: bool) -> Gtk.Box:
            st = software_deps.suite_status(suite_id, installed_pkgs=pkgs)
            card = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10), "card")
            card.get_style_context().add_class("suite-card")
            if hero:
                card.get_style_context().add_class(f"suite-card-{suite_id}")

            top = pack(card, Gtk.Box(spacing=8))
            pack(top, wrap_label(st["title"], "suite-title" if hero else "section-title"), True)
            if st["all_installed"]:
                pack(top, status_badge(tr("All installed", "✓ 已全部就绪"), "ok"))
            else:
                pack(top, status_badge(
                    tr(f"{st['installed_count']}/{st['total']} · {st['missing_count']} missing",
                       f"已装 {st['installed_count']}/{st['total']} · 缺 {st['missing_count']} 项"),
                    "warn",
                ))
            pack(card, wrap_label(st["subtitle"], "hint"))

            bar = style(Gtk.ProgressBar(), "metric-progress")
            frac = (st["installed_count"] / st["total"]) if st["total"] else 1.0
            bar.set_fraction(max(0.0, min(1.0, frac)))
            pack(card, bar)

            breakdown = tr(
                f"Official Repo: {len(st['repo'])} ({len(st['missing_repo'])} missing) · AUR: {len(st['aur'])} ({len(st['missing_aur'])} missing)",
                f"官方源：{len(st['repo'])} 项（缺 {len(st['missing_repo'])}）· AUR：{len(st['aur'])} 项（缺 {len(st['missing_aur'])}）",
            )
            pack(card, wrap_label(breakdown, "hint"))

            actions = pack(card, Gtk.Box(spacing=8))
            if not st["all_installed"]:
                btn_lbl = (
                    tr(f"Install Full Suite ({st['missing_count']})", f"安装完整套件（缺 {st['missing_count']} 项）")
                    if suite_id == "full"
                    else tr(f"Install Base Suite ({st['missing_count']})", f"安装基础套件（缺 {st['missing_count']} 项）")
                    if suite_id == "base"
                    else tr(f"Install Pack ({st['missing_count']})", f"安装此扩展包（缺 {st['missing_count']} 项）")
                )
                install_btn = style(Gtk.Button(label=btn_lbl), "accent-button" if suite_id == "full" else "small-button")
                preview_cmd = software_deps.build_install_command_preview(st["missing_repo"], st["missing_aur"])
                install_btn.set_tooltip_text(preview_cmd)
                install_btn.connect("clicked", lambda _b, s=st: self._run_suite_install(s))
                pack(actions, install_btn, True)
                self.suite_install_buttons[suite_id] = install_btn

                copy_btn = style(Gtk.Button(label=tr("Copy cmd", "复制命令")), "flat")
                copy_btn.connect("clicked", lambda _b, cmd=preview_cmd: self._copy_cmd(cmd))
                pack(actions, copy_btn)
            else:
                self.suite_install_buttons[suite_id] = None
                done_lbl = pack(actions, wrap_label(tr("Every package in this suite is already installed.", "该套件内的所有软件包均已安装。"), "hint"), True)
                done_lbl.set_valign(Gtk.Align.CENTER)

            exp = Gtk.Expander(label=tr(f"View package list ({st['total']})", f"展开查看包含软件清单（{st['total']} 项）"))
            manifest_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=3)
            missing_set = set(st["missing_repo"]) | set(st["missing_aur"])
            all_names = [(p, "Repo") for p in st["repo"]] + [(p, "AUR") for p in st["aur"]]
            missing_first = sorted(all_names, key=lambda pair: (pair[0] not in missing_set, pair[0]))
            preview_lines = []
            for p, src in missing_first:
                mark = "○" if p in missing_set else "✓"
                preview_lines.append(f"{mark} {p} [{src}]")
            lbl = wrap_label("   ".join(preview_lines), "hint")
            lbl.set_selectable(True)
            pack(manifest_box, lbl)
            exp.add(manifest_box)
            pack(card, exp)
            self.suite_cards[suite_id] = card
            return card

        grid_add(self.hero_suites_grid, _make_suite_card("full", hero=True))
        grid_add(self.hero_suites_grid, _make_suite_card("base", hero=True))
        for addon_id in ("experience_boost", "gaming_perf", "dev_containers", "media_capture", "ops_backup"):
            grid_add(self.addon_suites_grid, _make_suite_card(addon_id, hero=False))

        self.hero_suites_grid.show_all()
        self.addon_suites_grid.show_all()

    def _run_suite_install(self, st: dict):
        try:
            cmd = software_deps.run_terminal_install(st["missing_repo"], st["missing_aur"], title=st["title"])
        except ValueError as err:
            self.panel.feedback(str(err))
            return
        self.panel.launch_external(cmd)
        self.panel.feedback(tr(f"Opened terminal installer for {st['title']}", f"已在终端启动安装：{st['title']}"))

    def suspend(self):
        self._gate.invalidate()
        self._suites_gate.invalidate()
        self.busy = False

    def _refresh_suites_async(self):
        token = self._suites_gate.next()
        btn = getattr(self, "rescan_suites_btn", None)
        set_widgets_sensitive((btn,), False)

        def _done(pkgs):
            if not self._suites_gate.is_current(token) or not widget_alive(self, self.panel):
                return
            set_widgets_sensitive((btn,), True)
            self.render_suites(installed_pkgs=pkgs)

        def _failed(err):
            if not self._suites_gate.is_current(token) or not widget_alive(self, self.panel):
                return
            set_widgets_sensitive((btn,), True)
            self._set_notice(str(err))

        self.panel.work(software_deps.installed_pacman_packages, _done, _failed)

    def _copy_cmd(self, cmd: str):
        copy_to_clipboard(self.panel, cmd, tr("Install command copied to clipboard", "安装命令已复制到剪贴板"))

    def _build_pacman(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))

        left = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self.check_btn = style(Gtk.Button(label=tr("Check updates", "检查更新")), "accent-button")
        self.check_btn.connect("clicked", lambda _: self.refresh(check_updates=True))
        pkg_card = bento_card(tr("ARCH PACKAGES & CACHE", "ARCH 软件包与缓存"),
                              icon_name="system-software-install-symbolic", live=True, header_extra=self.check_btn)
        self.pkg_stats = pack(pkg_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))

        pkg_actions = pack(pkg_card, Gtk.Box(spacing=8))
        up_btn = style(Gtk.Button(label=tr("Full upgrade (terminal)", "终端完整升级")), "small-button")
        up_btn.set_tooltip_text(tr(
            "Runs official pacman -Syu upgrade and AUR upgrade (paru -Sua / yay -Sua) when an AUR helper is installed",
            "依次执行官方源完整更新与 AUR 增量更新（若已安装 paru 或 yay）",
        ))
        up_btn.connect("clicked", lambda _: self.panel.launch_external([self.panel.desktop_script(), "updates"]))
        self.clean_btn = style(Gtk.Button(label=tr("Clean cache…", "清理包缓存…")), "small-button")
        self.clean_btn.connect("clicked", lambda _: self._ask_clean_cache())
        pack(pkg_actions, up_btn, True)
        pack(pkg_actions, self.clean_btn, True)
        self.updates_box = pack(pkg_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4))
        pack(left, pkg_card)

        maint_card = bento_card(tr("DESKTOP MAINTENANCE", "桌面维护与自检"),
                                icon_name="preferences-system-symbolic", live=True)
        pack(maint_card, omni_action_grid([
            (tr("Repair desktop", "修复桌面部署"), "view-refresh-symbolic",
             lambda: self.panel.launch_external([self.panel.desktop_script(), "repair"])),
            (tr("Install status", "检查安装状态"), "object-select-symbolic",
             lambda: self.panel.launch_external([self.panel.desktop_script(), "status"])),
            (tr("Full diagnostics", "运行完整自检"), "applications-system-symbolic",
             lambda: self.panel.launch_external([self.panel.desktop_script(), "check"])),
            (tr("Open terminal", "打开终端"), "utilities-terminal-symbolic",
             lambda: self.panel.launch_external([self.panel.desktop_script(), "launch", "terminal"])),
        ]))
        pack(left, maint_card)
        grid_add(grid, left)

        # Right column: Redundant Software Cleanup (superseded by Niri 26.04 / Control Center)
        cleanup = bento_card(tr("REDUNDANT SOFTWARE CLEANUP", "可替代冗余软件清理"),
                             tr("Legacy packages already replaced by Niri and Selandia Control Center",
                                "以下旧工具已被 Niri 原生功能或控制中心替代，可安全卸载释放空间"),
                             icon_name="user-trash-symbolic", live=True)
        self.redundant_box = pack(cleanup, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        grid_add(grid, cleanup)
        return page

    def _build_containers(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))

        dref = style(Gtk.Button(label=tr("Refresh", "刷新")), "small-button")
        dref.connect("clicked", lambda _: self.refresh(check_updates=False))
        docker_card = bento_card(tr("DOCKER CONTAINERS", "DOCKER 容器管理"),
                                 icon_name="applications-engineering-symbolic", live=True, header_extra=dref)
        self.docker_box = pack(docker_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        grid_add(grid, docker_card)

        other_col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        pod_card = bento_card(tr("PODMAN & DISTROBOX SUBSYSTEMS", "Podman 无 Root 容器与 Distrobox"),
                              tr("Run isolated Ubuntu, Fedora or Debian container environments", "运行隔离的 Ubuntu、Fedora 或 Debian 开发容器并导出应用"),
                              icon_name="utilities-terminal-symbolic", live=False)
        for name, cmd in (("Podman", "podman"), ("Distrobox", "distrobox"), ("Flatpak", "flatpak")):
            ok = bool(shutil.which(cmd))
            pack(pod_card, data_row(
                wrap_label(name, "control-label"),
                status_badge(tr("Installed", "已安装") if ok else tr("Not installed", "未安装"), "ok" if ok else "warn"),
            ))
        pack(other_col, pod_card)
        grid_add(grid, other_col)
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

    def refresh(self, *, check_updates: bool = False):
        token = self._gate.next()
        self.busy = True
        self.check_btn.set_sensitive(False)
        self._set_notice(tr("Checking Arch updates and Docker…", "正在检查软件包更新与 Docker 状态…")
                         if check_updates else tr("Reading packages and containers…", "正在读取软件包与容器状态…"))

        def read():
            return (
                backend.read_package_state(check_updates=check_updates),
                backend.read_docker_state(),
                software_deps.detect_redundant_packages(),
            )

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
        self.check_btn.set_sensitive(True)
        self._set_notice(str(err))

    def _render(self, payload):
        if len(payload) == 3:
            pkg, dk, redundant = payload
        else:
            pkg, dk = payload
            redundant = software_deps.detect_redundant_packages()
        pkg = pkg if isinstance(pkg, dict) else {}
        dk = dk if isinstance(dk, dict) else {}
        redundant = [r for r in (redundant or []) if isinstance(r, dict)]
        self.busy = False
        self.check_btn.set_sensitive(True)
        self._set_notice("")

        for container in (self.pkg_stats, self.updates_box, self.docker_box, self.redundant_box):
            clear_container(container)

        if not redundant:
            pack(self.redundant_box, wrap_label(
                tr("No redundant legacy packages are installed.",
                   "未检测到已被原生功能替代的冗余旧软件包。"),
                "hint",
            ))
        else:
            for item in redundant:
                col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=1)
                col._row_expand = True
                pack(col, wrap_label(str(item.get("package") or ""), "control-label"))
                pack(col, wrap_label(tr("Replaced by: ", "已替代为：") + str(item.get("replaced_by") or ""), "hint"))
                pack(self.redundant_box, data_row(col, status_badge(tr("Redundant", "可清理"), "warn")))
            pkg_names = [str(r.get("package") or "") for r in redundant if r.get("package")]
            clean_btn = style(Gtk.Button(label=tr(f"Remove {len(pkg_names)} redundant packages (terminal)",
                                                  f"在终端安全卸载 {len(pkg_names)} 项冗余软件")), "accent-button")
            clean_btn.set_tooltip_text(software_deps.build_cleanup_command_preview(pkg_names))
            clean_btn.connect("clicked", lambda _b, ps=pkg_names: self.panel.launch_external(
                software_deps.run_terminal_cleanup(ps, title=tr("Clean Redundant Packages", "清理冗余旧软件包"))
            ))
            pack(self.redundant_box, clean_btn)

        pack(self.pkg_stats, data_row(
            wrap_label(tr("Installed packages", "已安装软件包"), "control-label"),
            status_badge(str(pkg.get("installed_count", 0)), "info"),
        ))
        orphans = list(pkg.get("orphans") or [])
        orphan_count = len(orphans)
        pack(self.pkg_stats, data_row(
            wrap_label(tr("Orphan packages", "孤立依赖包"), "control-label"),
            status_badge(str(orphan_count), "warn" if orphan_count else "ok"),
        ))
        cache_bytes = int(pkg.get("cache_bytes") or 0)
        cache_files = int(pkg.get("cache_files") or 0)
        cache_lbl = f"{format_bytes(cache_bytes)} ({cache_files})"
        pack(self.pkg_stats, data_row(
            wrap_label(tr("Pacman package cache", "Pacman 包缓存体积"), "control-label"),
            status_badge(cache_lbl, "warn" if cache_bytes > 1024**3 else "info"),
        ))

        if pkg.get("updates_checked"):
            used_fallback = bool(pkg.get("used_fallback_qu")) or (
                not shutil.which("checkupdates") and bool(pkg.get("pacman_available", True))
            )
            if used_fallback:
                pack(self.updates_box, data_row(
                    wrap_label(
                        tr("pacman-contrib (checkupdates) is missing; fallback pacman -Qu reads cached local sync databases and may miss recent updates.",
                           "未安装 pacman-contrib，已回退本地同步库检查，结果可能滞后，建议安装后重新检测。"),
                        "hint",
                    ),
                    status_badge(tr("Cached DB", "本地缓存"), "warn"),
                ))
            updates = list(pkg.get("updates") or [])
            aur_updates = list(pkg.get("aur_updates") or [])
            total = len(updates) + len(aur_updates)
            if total == 0:
                pack(self.updates_box, wrap_label(tr("System is up to date.", "所有软件包均为最新。"), "hint"))
            else:
                pack(self.updates_box, wrap_label(
                    tr(f"{len(updates)} official + {len(aur_updates)} AUR updates available:",
                       f"发现 {len(updates)} 个官方源更新 + {len(aur_updates)} 个 AUR 更新："),
                    "control-label",
                ))
                for line in (updates + aur_updates)[:14]:
                    pack(self.updates_box, wrap_label(f"• {line}", "hint"))
                if total > 14:
                    pack(self.updates_box, wrap_label(tr(f"… and {total - 14} more", f"… 还有 {total - 14} 项"), "hint"))
        elif orphans:
            pack(self.updates_box, wrap_label(
                tr("Orphans: ", "孤立包：") + ", ".join(str(x) for x in orphans[:8]), "hint",
            ))

        if not dk.get("installed"):
            pack(self.docker_box, wrap_label(tr("Docker is not installed. Use the dependency strip or Full Suite to install.",
                                                "本机未安装 Docker，点击本卡片内的安装按钮即可一键安装。"), "hint"))
        elif not dk.get("running"):
            dk_err = dk.get("error") or ""
            pack(self.docker_box, wrap_label(
                tr("Docker daemon is stopped or requires docker group access.", "Docker 守护进程未运行或当前用户暂无权限。")
                + (f"\n{dk_err}" if dk_err else ""),
                "hint",
            ))
            start_btn = style(Gtk.Button(label=tr("Start docker.service", "启动 Docker 服务")), "accent-button")
            start_btn.connect("clicked", lambda b: self._start_docker(b))
            pack(self.docker_box, start_btn)
        else:
            containers = [c for c in (dk.get("containers") or []) if isinstance(c, dict)]
            if not containers:
                pack(self.docker_box, wrap_label(tr("Docker is running; no containers found.", "Docker 服务运行中，当前没有容器。"), "hint"))
            for c in containers:
                c_name = str(c.get("name") or "")
                c_state = str(c.get("state") or "unknown")
                col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=1)
                col._row_expand = True
                pack(col, wrap_label(c_name, "control-label"))
                sub = f"{c.get('image', '')} · {c.get('status', '')}"
                if c.get("ports"):
                    sub += f"\n{c['ports']}"
                pack(col, wrap_label(sub, "hint"))
                running = c_state == "running"
                acts = Gtk.Box(spacing=4)
                pack(acts, status_badge(c_state, "ok" if running else "warn"))
                tbtn = style(Gtk.Button(label=tr("Stop", "停止") if running else tr("Start", "启动")), "small-button")
                rbtn = style(Gtk.Button(label=tr("Restart", "重启")), "small-button")
                tbtn.connect("clicked", lambda _b, n=c_name, a=("stop" if running else "start"), btns=(tbtn, rbtn): self._docker_op(n, a, btns))
                rbtn.connect("clicked", lambda _b, n=c_name, btns=(tbtn, rbtn): self._docker_op(n, "restart", btns))
                pack(acts, tbtn)
                pack(acts, rbtn)
                pack(self.docker_box, data_row(col, acts))

        for container in (self.pkg_stats, self.updates_box, self.docker_box, self.redundant_box):
            container.show_all()

    def _ask_clean_cache(self):
        self._clear_confirm()
        bar, cancel = inline_confirm_bar(
            tr("Clean old Pacman package cache (keeps latest versions, requires Polkit)?",
               "确认清理旧版 Pacman 包缓存？（保留最新两版缓存，需要管理员授权）"),
            tr("Clean cache", "确认清理"),
            self._do_clean_cache,
            self._clear_confirm,
        )
        self.confirm_slot.add(bar)
        self.confirm_slot.set_no_show_all(False)
        self.confirm_slot.show_all()
        self.confirm_slot.set_no_show_all(True)
        cancel.grab_focus()

    def _do_clean_cache(self):
        self._clear_confirm()
        self._gate.invalidate()
        set_widgets_sensitive((self.clean_btn,), False)
        self._set_notice(tr("Cleaning pacman cache…", "正在清理 Pacman 缓存…"))
        self.panel.work(
            backend.clean_cache,
            lambda _: (set_widgets_sensitive((self.clean_btn,), True), self.panel.feedback(tr("Package cache cleaned", "包缓存已清理")), self.refresh()),
            lambda err: (set_widgets_sensitive((self.clean_btn,), True), self._set_notice(str(err))),
            commit=True,
        )

    def _start_docker(self, btn: Gtk.Widget | None = None):
        self._gate.invalidate()
        set_widgets_sensitive((btn,), False)
        self._set_notice(tr("Starting docker.service…", "正在启动 docker.service…"))
        self.panel.work(
            backend.start_docker_daemon,
            lambda _: (set_widgets_sensitive((btn,), True), self.refresh()),
            lambda err: (set_widgets_sensitive((btn,), True), self._set_notice(str(err))),
            commit=True,
        )

    def _docker_op(self, name: str, action: str, buttons: tuple[Gtk.Widget, ...] = ()):
        if not name:
            return
        self._gate.invalidate()
        set_widgets_sensitive(buttons, False)
        self._set_notice(tr(f"Docker: {action} {name}…", f"正在对容器 {name} 执行 {action}…"))
        self.panel.work(
            lambda: backend.control_container(name, action),
            lambda _: (set_widgets_sensitive(buttons, True), self.panel.feedback(tr(f"Container {name}: {action}", f"容器 {name} 已完成 {action}")), self.refresh()),
            lambda err: (set_widgets_sensitive(buttons, True), self._set_notice(str(err))),
            commit=True,
        )
