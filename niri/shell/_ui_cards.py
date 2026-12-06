"""Card containers, package install callouts, subtab bar, and performance quick strip."""
from __future__ import annotations

import logging
import subprocess
import sys

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk

from _ui_provenance import BASE, ConfigProvenanceStrip, _active_live, _dispatch_work
from _ui_runtime import widget_alive
import capability_registry
from control_widgets import icon, pack, status_badge, style, wrap_label
import frontend_state
from i18n import tr
import performance_backend as perf_backend
import software_deps

_LOG = logging.getLogger(__name__)

_AUR_FALLBACK_CACHE: frozenset[str] | None = None
_SUBMENU_INDEX_KEY: int | None = None
_SUBMENU_PKG_INDEX: dict[str, tuple[str, str, str]] = {}


def run_terminal_command(argv: list[str], *, title: str = "") -> list[str]:
    """Return safe argv to launch a real command inside the user's held terminal."""
    win_title = title or tr("Selandia Utility", "Selandia 工具终端")
    return [
        sys.executable, "-B", str(BASE / "shell/component_preferences.py"),
        "terminal", "--class", "selandia-settings", "--title", win_title, "--hold",
        "--", *argv,
    ]


def _aur_fallback_packages() -> frozenset[str]:
    global _AUR_FALLBACK_CACHE
    if _AUR_FALLBACK_CACHE is None:
        try:
            _, base_aur = software_deps.parse_base_packages_txt()
            _AUR_FALLBACK_CACHE = frozenset(base_aur)
        except (OSError, ValueError, RuntimeError) as exc:
            _LOG.debug("Unable to parse base packages for AUR fallback: %s", exc)
            _AUR_FALLBACK_CACHE = frozenset()
    return _AUR_FALLBACK_CACHE


def _get_submenu_pkg_index() -> dict[str, tuple[str, str, str]]:
    global _SUBMENU_INDEX_KEY, _SUBMENU_PKG_INDEX
    deps_map = software_deps.SUBMENU_DEPS
    key = id(deps_map)
    if _SUBMENU_INDEX_KEY != key or not _SUBMENU_PKG_INDEX:
        index: dict[str, tuple[str, str, str]] = {}
        for deps in deps_map.values():
            for dep in deps:
                index.setdefault(dep.package, (dep.source, dep.role_en, dep.role_zh))
        _SUBMENU_PKG_INDEX = index
        _SUBMENU_INDEX_KEY = key
    return _SUBMENU_PKG_INDEX


def _lookup_pkg_meta(pkg_name: str) -> tuple[str, str]:
    """Return ``(source, localized_role)`` for a package across all submenu definitions."""
    hit = _get_submenu_pkg_index().get(pkg_name)
    if hit is not None:
        return hit[0], tr(hit[1], hit[2])
    if pkg_name in _aur_fallback_packages():
        return "aur", ""
    return "repo", ""


def _split_repo_aur(packages: list[str] | tuple[str, ...]) -> tuple[list[str], list[str]]:
    repo: list[str] = []
    aur: list[str] = []
    seen: set[str] = set()
    for pkg in packages:
        if not pkg or pkg in seen:
            continue
        seen.add(pkg)
        src, _ = _lookup_pkg_meta(pkg)
        (aur if src == "aur" else repo).append(pkg)
    return repo, aur


def _launch_package_install(packages: list[str] | tuple[str, ...], *, panel=None, anchor: Gtk.Widget | None = None) -> None:
    """Launch an interactive terminal installer for missing packages (never partial-upgrades)."""
    repo_pkgs, aur_pkgs = _split_repo_aur(packages)
    if not repo_pkgs and not aur_pkgs:
        return
    names = ", ".join(repo_pkgs + aur_pkgs)
    target_panel = panel
    if target_panel is None and anchor is not None:
        top = anchor.get_toplevel()
        if hasattr(top, "launch_external"):
            target_panel = top
    try:
        cmd = software_deps.run_terminal_install(
            repo_pkgs, aur_pkgs,
            title=tr(f"Install {names}", f"安装软件：{names}"),
        )
    except (ValueError, RuntimeError) as err:
        if target_panel is not None and hasattr(target_panel, "feedback"):
            target_panel.feedback(str(err) or type(err).__name__, True)
        return
    if target_panel is not None and hasattr(target_panel, "launch_external"):
        target_panel.launch_external(cmd)
    else:
        try:
            subprocess.Popen(
                cmd,
                start_new_session=True,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
        except OSError as exc:
            _LOG.debug("Fallback terminal installer launch failed: %s", exc)
    if target_panel is not None and hasattr(target_panel, "feedback"):
        preview = software_deps.build_install_command_preview(repo_pkgs, aur_pkgs)
        target_panel.feedback(tr("Opened terminal installer: ", "已打开终端执行安装：") + preview)


def inline_install_callout(missing_pkgs: list[str] | tuple[str, ...], *, panel=None,
                           any_of: bool = False) -> Gtk.Box:
    """Contextual inline missing-software notice + one-click Install button for one feature module."""
    pkgs = list(dict.fromkeys(missing_pkgs))
    install_targets = pkgs[:1] if any_of and len(pkgs) > 1 else pkgs
    repo_pkgs, aur_pkgs = _split_repo_aur(install_targets)
    names_disp = " / ".join(pkgs) if any_of else ", ".join(pkgs)
    role_hints = [role for p in pkgs[:2] if (role := _lookup_pkg_meta(p)[1])]
    role_suffix = f" · {role_hints[0]}" if len(role_hints) == 1 else ""

    bar = style(Gtk.Box(spacing=10), "module-install-bar")
    ic = icon("system-software-install-symbolic", 16)
    ic.set_valign(Gtk.Align.CENTER)
    pack(bar, ic)

    text_col = pack(bar, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=1), True)
    pack(text_col, wrap_label(
        tr(f"Software not installed: {names_disp}", f"未安装所需软件：{names_disp}"),
        "module-install-pkg",
    ))
    pack(text_col, wrap_label(
        tr("Install to unlock this module" + role_suffix, "安装后即可自动启用该功能模块" + role_suffix),
        "module-install-hint",
    ))

    btn_label = (
        tr(f"Install {install_targets[0]}", f"安装 {install_targets[0]}")
        if len(install_targets) == 1
        else tr(f"Install ({len(install_targets)})", f"一键安装（{len(install_targets)}）")
    )
    btn = style(Gtk.Button(label=btn_label), "accent-button")
    btn.get_style_context().add_class("small-button")
    btn.set_valign(Gtk.Align.CENTER)
    btn.set_tooltip_text(software_deps.build_install_command_preview(repo_pkgs, aur_pkgs))
    btn.connect("clicked", lambda b: _launch_package_install(install_targets, panel=panel, anchor=b))
    pack(bar, btn)
    bar.install_button = btn
    return bar


def capability_badge(live: bool = False, *, requires: tuple[str, ...] = (),
                     any_of: bool = False, installed_pkgs: set[str] | None = None) -> Gtk.Label:
    """Honest semantic chip: missing software -> warn, live wired -> ok, pending backend -> muted."""
    if requires:
        ok, missing = capability_registry.check_packages(requires, any_of=any_of, installed_pkgs=installed_pkgs)
        if not ok:
            miss_txt = " / ".join(missing) if any_of else ", ".join(missing)
            badge = status_badge(tr(f"Not installed: {miss_txt}", f"未安装 {miss_txt}"), "warn")
            badge.set_tooltip_text(tr(
                f"Click Install inside this card to install {miss_txt} and enable this module.",
                f"点击本模块内的安装按钮安装 {miss_txt} 后即可启用。",
            ))
            return badge
    if live:
        return status_badge(tr("LIVE", "实时接入"), "ok")
    badge = status_badge(tr("Backend pending", "待接后端"), "")
    badge.set_tooltip_text(tr(
        "Control unavailable until its backend handler is connected.",
        "后端处理程序未接入，此项暂不可用。",
    ))
    return badge


def bento_card(title: str, subtitle: str = "", *, icon_name: str | None = None,
               live: bool | None = None, requires: tuple[str, ...] = (),
               any_of: bool = False, header_extra: Gtk.Widget | None = None,
               installed_pkgs: set[str] | None = None, panel=None,
               config_id: str | tuple[str, ...] | None = None,
               page_key: str | None = None) -> Gtk.Box:
    """Settings card container with inline package install prompt and optional ConfigProvenanceStrip."""
    card = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10), "card")
    card.get_style_context().add_class("bento-card")
    hdr = pack(card, Gtk.Box(spacing=8))
    if icon_name:
        ic_wrap = style(Gtk.Box(), "bento-icon-wrap")
        ic_wrap.set_valign(Gtk.Align.CENTER)
        pack(ic_wrap, icon(icon_name, 16))
        pack(hdr, ic_wrap)
    title_col = pack(hdr, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=1), True)
    pack(title_col, wrap_label(title, "section-title"))
    if subtitle:
        pack(title_col, wrap_label(subtitle, "hint"))
    if header_extra is not None:
        header_extra.set_valign(Gtk.Align.CENTER)
        pack(hdr, header_extra)
    missing: list[str] = []
    if requires:
        ok, missing = capability_registry.check_packages(requires, any_of=any_of, installed_pkgs=installed_pkgs)
        if not ok:
            card.get_style_context().add_class("module-missing")
    if live is not None or requires:
        badge = capability_badge(bool(live), requires=requires, any_of=any_of, installed_pkgs=installed_pkgs)
        badge.set_valign(Gtk.Align.CENTER)
        pack(hdr, badge)
    if missing:
        callout = inline_install_callout(missing, panel=panel, any_of=any_of)
        pack(card, callout)
        card.install_callout = callout

    if config_id:
        ids = (config_id,) if isinstance(config_id, str) else tuple(config_id)
        strips: list[ConfigProvenanceStrip] = []
        live_reg = _active_live()
        # pack_end pins provenance strips cleanly to the bottom even as controls are pack_start'ed.
        for sid in reversed(ids):
            strip = ConfigProvenanceStrip(sid, panel=panel, page_key=page_key)
            card.pack_end(strip, False, False, 0)
            if live_reg is not None:
                live_reg.register_strip(sid, strip, page_key=page_key)
            strips.insert(0, strip)
        card.provenance_strips = strips
        card.provenance_strip = strips[0] if strips else None
    return card


def _lock_widget(cap: dict, *, panel=None) -> Gtk.Widget:
    """For missing software, return a clickable inline Install button; otherwise a status badge."""
    missing = cap.get("missing") or []
    if missing:
        any_of = bool(cap.get("any_of", False))
        install_targets = list(missing[:1]) if (any_of and len(missing) > 1) else list(missing)
        repo_pkgs, aur_pkgs = _split_repo_aur(install_targets)
        btn_label = (
            tr(f"Install {install_targets[0]}", f"安装 {install_targets[0]}")
            if len(install_targets) == 1
            else tr(f"Install ({len(install_targets)})", f"一键安装（{len(install_targets)}）")
        )
        btn = style(Gtk.Button(label=btn_label), "small-button")
        btn.get_style_context().add_class("cap-chip")
        btn.set_valign(Gtk.Align.CENTER)
        sep = " / " if any_of else ", "
        btn.set_tooltip_text(
            tr(f"Software not installed ({sep.join(missing)}) · Click to install: ",
               f"软件未安装（{sep.join(missing)}）· 点击立即安装：")
            + software_deps.build_install_command_preview(repo_pkgs, aur_pkgs)
        )
        btn.connect("clicked", lambda b: _launch_package_install(install_targets, panel=panel, anchor=b))
        return btn
    chip = status_badge(cap["badge"], cap["badge_kind"])
    chip.get_style_context().add_class("cap-chip")
    chip.set_valign(Gtk.Align.CENTER)
    chip.set_tooltip_text(cap["reason"])
    return chip


class DependencyStrip(Gtk.Box):
    """Compatibility helper retained for tests; no longer rendered on Control Center pages."""

    def __init__(self, page_key: str, panel, *, installed_pkgs: set[str] | None = None, on_refresh=None):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        self.page_key = page_key
        self.panel = panel
        self._on_refresh = on_refresh
        self.install_all_btn: Gtk.Button | None = None
        self.per_pkg_install_buttons: dict[str, Gtk.Button] = {}
        self.status_data: dict = {}
        self.reload(installed_pkgs=installed_pkgs)

    def reload(self, *, installed_pkgs: set[str] | None = None) -> None:
        for child in self.get_children():
            child.destroy()
        self.install_all_btn = None
        self.per_pkg_install_buttons = {}
        st = software_deps.submenu_status(self.page_key, installed_pkgs=installed_pkgs)
        self.status_data = st
        if st["all_installed"] or st["total"] == 0:
            self.set_no_show_all(True)
            self.hide()
            return
        self.set_no_show_all(False)
        callout = inline_install_callout(st["missing_all"], panel=self.panel)
        pack(self, callout)
        self.install_all_btn = callout.install_button
        for pkg in st["missing_all"]:
            btn = style(Gtk.Button(label=tr(f"Install {pkg}", f"安装 {pkg}")), "small-button")
            btn.connect("clicked", lambda b, p=pkg: _launch_package_install([p], panel=self.panel, anchor=b))
            self.per_pkg_install_buttons[pkg] = btn
        self.show_all()


class SubtabBar(Gtk.Box):
    """Segmented subtab switcher paired with a Gtk.Stack."""

    def __init__(self, tabs: tuple[tuple[str, str, str], ...], on_select=None):
        super().__init__(spacing=6)
        style(self, "md3-subtabs")
        self.tabs = tabs
        self._on_select = on_select
        self._guard = False
        self.buttons: dict[str, Gtk.ToggleButton] = {}
        self.current = tabs[0][0] if tabs else ""
        for key, en, zh in tabs:
            btn = Gtk.ToggleButton(label=tr(en, zh))
            btn.connect("toggled", self._toggled, key)
            pack(self, btn, True)
            self.buttons[key] = btn
        if self.current:
            self.select(self.current, notify=False)

    def _toggled(self, btn, key: str) -> None:
        if self._guard:
            return
        if not btn.get_active():
            if self.current == key:
                self._guard = True
                try:
                    btn.set_active(True)
                finally:
                    self._guard = False
            return
        self.select(key, notify=True)

    def select(self, key: str, *, notify: bool = True) -> None:
        if key not in self.buttons:
            return
        self.current = key
        self._guard = True
        try:
            for k, b in self.buttons.items():
                active = k == key
                b.set_active(active)
                ctx = b.get_style_context()
                (ctx.add_class if active else ctx.remove_class)("active")
        finally:
            self._guard = False
        if notify and callable(self._on_select):
            self._on_select(key)

    def cycle(self, delta: int) -> None:
        keys = [t[0] for t in self.tabs]
        if not keys:
            return
        idx = keys.index(self.current) if self.current in keys else 0
        self.select(keys[(idx + delta) % len(keys)], notify=True)


def _push_island_perf(st: dict) -> None:
    try:
        import island
        island.send("perf", **perf_backend.bar_payload(st))
    except (ImportError, OSError, RuntimeError, ValueError) as exc:
        _LOG.debug("Unable to push perf state to island: %s", exc)


class PerformanceQuickStrip(Gtk.Box):
    """4-mode tactile quick performance mode switcher (Eco / Balanced / Performance / Gaming)."""

    def __init__(self, panel, *, compact: bool = False, on_changed=None):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self.panel = panel
        self.on_changed = on_changed
        self._compact = bool(compact)
        self._guard = False
        self._op_epoch = 0
        self._last_state: dict | None = None
        self.buttons: dict[str, Gtk.ToggleButton] = {}
        style(self, "perf-strip-card")

        hdr = pack(self, Gtk.Box(spacing=8))
        title_txt = tr("PERFORMANCE", "性能档位") if compact else tr("PERFORMANCE PROFILE", "性能档位与自动切换")
        pack(hdr, wrap_label(title_txt, "section-title"), True)
        self.auto_btn = style(Gtk.ToggleButton(label=tr("⚡ Auto Switch", "⚡ 自动切换")), "perf-auto-btn")
        self.auto_btn.set_tooltip_text(tr(
            "Switches to Gaming profile when a game starts and restores the baseline work profile on exit",
            "检测到游戏启动时自动切换游戏档位，退出后恢复日常档位",
        ))
        self.auto_btn.connect("toggled", self._on_auto_toggled)
        pack(hdr, self.auto_btn)
        self.hw_badge = pack(hdr, status_badge(tr("Balanced", "平衡模式"), "info"))
        self.gov_label = wrap_label("", "hint")
        self.gov_label.set_valign(Gtk.Align.CENTER)
        if compact:
            self.gov_label.set_no_show_all(True)
            self.gov_label.hide()
        else:
            pack(hdr, self.gov_label)

        row = pack(self, style(Gtk.Box(spacing=8), "perf-mode-row"))
        for spec in perf_backend.MODES:
            mode_id = spec["id"]
            btn = style(Gtk.ToggleButton(), "perf-mode-btn")
            btn.get_style_context().add_class(f"perf-{mode_id}")
            inner = Gtk.Box(orientation=Gtk.Orientation.VERTICAL if not compact else Gtk.Orientation.HORIZONTAL,
                            spacing=3 if not compact else 6)
            inner.set_halign(Gtk.Align.CENTER)
            top_line = pack(inner, Gtk.Box(spacing=6))
            top_line.set_halign(Gtk.Align.CENTER)
            pack(top_line, style(Gtk.Label(label=spec["glyph"]), "perf-glyph"))
            pack(top_line, style(Gtk.Label(label=tr(spec["en"], spec["zh"])), "perf-name"))
            if not compact:
                sub = wrap_label(tr(spec["short_en"], spec["short_zh"]), "hint")
                sub.set_justify(Gtk.Justification.CENTER)
                sub.set_xalign(0.5)
                pack(inner, sub)
            btn.add(inner)
            btn.set_tooltip_text(tr(spec["desc_en"], spec["desc_zh"]))
            btn.connect("toggled", self._on_toggled, mode_id)
            pack(row, btn, True)
            self.buttons[mode_id] = btn

        self.desc_label = pack(self, wrap_label("", "hint"))
        self.refresh()

    def _next_epoch(self) -> int:
        self._op_epoch += 1
        return self._op_epoch

    def refresh(self) -> None:
        epoch = self._next_epoch()
        if hasattr(self.panel, "work"):
            self.panel.work(
                perf_backend.read_state,
                lambda st, ep=epoch: self.apply_state(st) if ep == self._op_epoch else None,
            )
        else:
            self.apply_state(perf_backend.read_state())

    def apply_state(self, st: dict) -> None:
        if not widget_alive(self):
            return
        self._last_state = dict(st)
        mode = st.get("mode", "balanced")
        auto_on = bool(st.get("auto_dynamic", True))
        self._guard = True
        try:
            for key, btn in self.buttons.items():
                active = key == mode
                btn.set_active(active)
                ctx = btn.get_style_context()
                (ctx.add_class if active else ctx.remove_class)("active")
            if hasattr(self, "auto_btn"):
                self.auto_btn.set_active(auto_on)
                actx = self.auto_btn.get_style_context()
                (actx.add_class if auto_on else actx.remove_class)("active")
                self.auto_btn.set_label(tr("⚡ Auto: ON", "⚡ 自动切换：开") if auto_on else tr("⚡ Auto: OFF", "⚡ 自动切换：关"))
        finally:
            self._guard = False
        self.hw_badge.set_text(f"{st.get('glyph', '')}  {st.get('label', mode)}")
        bctx = self.hw_badge.get_style_context()
        for cls in ("ok", "warn", "err", "info"):
            bctx.remove_class(cls)
        bctx.add_class({"eco": "ok", "balanced": "info", "performance": "warn", "gaming": "err"}.get(mode, "info"))
        epp = st.get("epp", "") or st.get("governor", "")
        gm = tr(" · GameMode ON", " · GameMode 运行中") if st.get("gamemode_active") else ""
        ppd_hint = "" if st.get("ppd_installed") else tr(
            " · Profile only (install power-profiles-daemon for ACPI hardware control)",
            " · 仅记录档位（安装 power-profiles-daemon 可接管硬件功耗）",
        )
        gov_txt = f"{epp}{gm}"
        self.gov_label.set_text(gov_txt)
        desc_parts = [st.get("description", "")]
        if self._compact and gov_txt:
            desc_parts.append(gov_txt)
        base_desc = " · ".join(p for p in desc_parts if p)
        self.desc_label.set_text(base_desc + ppd_hint)

    def _revert_toggle(self, btn: Gtk.ToggleButton, fallback_active: bool) -> None:
        if not widget_alive(self):
            return
        if self._last_state is not None:
            self.apply_state(self._last_state)
            return
        self._guard = True
        try:
            btn.set_active(fallback_active)
        finally:
            self._guard = False

    def _on_auto_toggled(self, btn: Gtk.ToggleButton) -> None:
        if self._guard:
            return
        enabled = bool(btn.get_active())
        epoch = self._next_epoch()

        def op():
            st = perf_backend.set_auto_policy(auto_dynamic=enabled)
            frontend_state.set_value("perf.auto_dynamic", enabled)
            _push_island_perf(st)
            return st

        def done(st):
            if epoch != self._op_epoch or not widget_alive(self):
                return
            self.apply_state(st)
            if hasattr(self.panel, "sync_header_perf"):
                self.panel.sync_header_perf(st)
            if hasattr(self.panel, "feedback"):
                self.panel.feedback(tr(
                    "Dynamic Work/Gaming auto-switching enabled" if enabled else "Dynamic auto-switching paused (manual mode)",
                    "已开启游戏/办公实时自动切换" if enabled else "已切换为手动性能档位锁定",
                ))

        def fail(err):
            if epoch == self._op_epoch:
                self._revert_toggle(btn, not enabled)
            if hasattr(self.panel, "feedback"):
                self.panel.feedback(str(err), True)

        _dispatch_work(self.panel, op, done, fail, commit=True)

    def _on_toggled(self, btn: Gtk.ToggleButton, mode_id: str) -> None:
        if self._guard:
            return
        if not btn.get_active():
            self._guard = True
            try:
                btn.set_active(True)
            finally:
                self._guard = False
            return
        epoch = self._next_epoch()

        def op():
            st = perf_backend.set_mode(mode_id)
            _push_island_perf(st)
            return st

        def done(st):
            if epoch != self._op_epoch or not widget_alive(self):
                return
            self.apply_state(st)
            if hasattr(self.panel, "sync_header_perf"):
                self.panel.sync_header_perf(st)
            if hasattr(self.panel, "feedback"):
                self.panel.feedback(tr(f"Performance mode: {st['label']}", f"已切换性能模式：{st['label']}"))
            if callable(self.on_changed):
                self.on_changed(st)

        def fail(err):
            if epoch == self._op_epoch:
                self._revert_toggle(btn, False)
            if hasattr(self.panel, "feedback"):
                self.panel.feedback(str(err), True)

        _dispatch_work(self.panel, op, done, fail, commit=True)


def omni_action_grid(actions: list[tuple], *, columns: int = 2,
                     installed_pkgs: set[str] | None = None) -> Gtk.Grid:
    """Uniform grid of action buttons; missing packages disable action & attach inline install row."""
    cols = max(1, int(columns))
    grid = Gtk.Grid(column_spacing=8, row_spacing=8, column_homogeneous=True)
    missing_collected: list[str] = []
    for idx, entry in enumerate(actions):
        label_txt, icon_name, cb = entry[0], entry[1], entry[2]
        reqs = tuple(entry[3]) if len(entry) >= 4 and entry[3] else ()
        ok, missing = capability_registry.check_packages(reqs, installed_pkgs=installed_pkgs) if reqs else (True, [])
        btn = style(Gtk.Button(), "small-button")
        inner = Gtk.Box(spacing=6)
        inner.set_halign(Gtk.Align.CENTER)
        if icon_name:
            pack(inner, icon(icon_name, 15))
        pack(inner, Gtk.Label(label=label_txt))
        btn.add(inner)
        btn.set_sensitive(ok)
        if not ok:
            miss = ", ".join(missing)
            missing_collected.extend(missing)
            btn.set_tooltip_text(tr(f"Not installed ({miss}) — use Install button below", f"软件未安装（{miss}）— 请点击下方安装按钮"))
        btn.connect("clicked", lambda _b, fn=cb, ready=ok: fn() if ready else None)
        grid.attach(btn, idx % cols, idx // cols, 1, 1)
    if missing_collected:
        rows_used = (len(actions) + cols - 1) // cols
        grid.attach(inline_install_callout(missing_collected), 0, rows_used, cols, 1)
    return grid
