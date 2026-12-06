"""Packages, Package Suites (Full / Base), Mirrors & Containers."""
from __future__ import annotations

import shutil

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk, Pango

from _panel_runtime import (
    AsyncGate,
    clear_container,
    copy_to_clipboard,
    set_widgets_sensitive,
    widget_alive,
)
from _ui_runtime import set_accessible_name
from control_widgets import (
    card_grid,
    data_row,
    grid_add,
    icon,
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

_DOT_SEP = " · "
_DEFAULT_MISSING_PREVIEW = 16
_COMPACT_BREAKPOINT = 720
_WIDE_BREAKPOINT = 960


def _layout_mode_for_width(width: int) -> str:
    if width < _COMPACT_BREAKPOINT:
        return "compact"
    if width < _WIDE_BREAKPOINT:
        return "medium"
    return "wide"


def _estimate_content_width(panel) -> int:
    panel_w = int(getattr(panel, "panel_width", 1200) or 1200)
    if panel_w >= 650:
        return max(480, panel_w - 260)
    return max(420, panel_w)


def _reset_grid(grid: Gtk.Grid) -> None:
    clear_container(grid)
    grid._row = 0
    grid._col = 0
    grid._row_parity = 0
    grid._items = 0


def _ellipsized_label(value: str, css: str | None = None, *, max_chars: int = 48, xalign: float = 0.0) -> Gtk.Label:
    lbl = Gtk.Label(label=value, xalign=xalign)
    lbl.set_ellipsize(Pango.EllipsizeMode.END)
    lbl.set_width_chars(1)
    lbl.set_max_width_chars(max_chars)
    if css:
        style(lbl, css)
    return lbl


def _safe_wrap_label(value: str, css: str | None = None, *, max_chars: int = 88) -> Gtk.Label:
    lbl = wrap_label(value, css)
    lbl.set_width_chars(1)
    lbl.set_max_width_chars(max_chars)
    return lbl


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
        self._resize_idle_id = 0
        self._layout_mode = _layout_mode_for_width(_estimate_content_width(panel))
        self._pending_mode: str | None = None
        self._suite_filter = "all"
        self._suite_query = ""
        self._filter_guard = False
        self._expand_all_active = False
        self._suites_scan_error = ""
        self._last_installed_pkgs: set[str] | None = None
        self._last_redundant_pkgs: list[dict] | None = None

        self.suite_cards: dict[str, Gtk.Box] = {}
        self.suite_install_buttons: dict[str, Gtk.Button | None] = {}
        self.suite_status_badges: dict[str, Gtk.Label] = {}
        self.suite_action_slots: dict[str, Gtk.Box] = {}
        self.suite_disclosures: dict[str, dict[str, Gtk.ToggleButton]] = {}
        self.suite_filter_buttons: dict[str, Gtk.ToggleButton] = {}
        self._suite_header_rows: list[tuple[Gtk.Box, Gtk.Box, Gtk.Label, Gtk.Box]] = []
        self._suite_pkg_flows: list[Gtk.FlowBox] = []
        self._badge_size_group = Gtk.SizeGroup(mode=Gtk.SizeGroupMode.HORIZONTAL)
        self._action_size_group = Gtk.SizeGroup(mode=Gtk.SizeGroupMode.HORIZONTAL)
        self.connect("destroy", lambda *_: self.suspend())
        wide = getattr(panel, "panel_width", 1200) >= 1020

        # Missing packages are auto-detected inline inside each feature card.
        self.subtabs = SubtabBar(self.SUBTABS, lambda k: self.stack.set_visible_child_name(k))
        pack(self, self.subtabs)

        self.notice = pack(self, _safe_wrap_label("", "hint"))
        self.notice.set_no_show_all(True)
        self.confirm_slot = pack(self, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        self.confirm_slot.set_no_show_all(True)

        self.stack = Gtk.Stack()
        self.stack.set_hhomogeneous(False)
        self.stack.set_vhomogeneous(False)
        self.stack.set_transition_type(Gtk.StackTransitionType.CROSSFADE)
        self.stack.set_transition_duration(120)

        self.stack.add_named(self._build_suites(), "suites")
        self.stack.add_named(self._build_pacman(wide), "pacman")
        self.stack.add_named(self._build_containers(wide), "containers")
        pack(self, self.stack, True)

    def _build_suites(self) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        page.set_hexpand(True)
        page.connect("size-allocate", self._on_suites_size_allocate)
        self._suites_page = page

        # Top overview summary banner
        self.overview_banner = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10), "card")
        self.overview_banner.get_style_context().add_class("suite-overview-banner")
        pack(page, self.overview_banner)

        compact = self._layout_mode == "compact"
        self._overview_top_row = Gtk.Box(
            orientation=Gtk.Orientation.VERTICAL if compact else Gtk.Orientation.HORIZONTAL,
            spacing=8,
        )
        pack(self.overview_banner, self._overview_top_row)

        title_row = Gtk.Box(spacing=8)
        title_row.set_hexpand(True)
        title_row.set_valign(Gtk.Align.CENTER)
        self._overview_icon_wrap = style(Gtk.Box(), "suite-icon-wrap")
        self._overview_icon_wrap.set_valign(Gtk.Align.CENTER)
        self._overview_icon_img = icon("system-software-install-symbolic", 16)
        self._overview_icon_wrap.add(self._overview_icon_img)
        pack(title_row, self._overview_icon_wrap)

        title_col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
        title_col.set_hexpand(True)
        heading_line = Gtk.Box(spacing=8)
        heading_lbl = _ellipsized_label(tr("Software Suites", "软件套件总览"), "suite-title", max_chars=34)
        heading_lbl.set_valign(Gtk.Align.CENTER)
        pack(heading_line, heading_lbl)
        self.overview_status_badge = status_badge(tr("Checking", "检测中"), "info")
        self.overview_status_badge.set_valign(Gtk.Align.CENTER)
        pack(heading_line, self.overview_status_badge)
        pack(title_col, heading_line)
        self._overview_subtitle = _safe_wrap_label(
            tr(
                "Core desktop packages and optional packs across all 25 Control Center pages (pacman & paru).",
                "统一管理核心桌面套件与覆盖全部 25 个控制中心页面的扩展包（通过 pacman 与 paru 安全安装）。",
            ),
            "hint",
            max_chars=92,
        )
        pack(title_col, self._overview_subtitle)
        pack(title_row, title_col, True)
        pack(self._overview_top_row, title_row, True)

        self._overview_actions = Gtk.Box(spacing=6)
        self._overview_actions.set_valign(Gtk.Align.CENTER)
        self._overview_actions.set_halign(Gtk.Align.START if compact else Gtk.Align.END)
        self.toggle_expand_all_btn = style(Gtk.Button(label=tr("Expand all", "展开全部")), "small-button")
        self.toggle_expand_all_btn.set_valign(Gtk.Align.CENTER)
        self.toggle_expand_all_btn.connect("clicked", lambda _: self._toggle_expand_all())
        pack(self._overview_actions, self.toggle_expand_all_btn)

        self.rescan_suites_btn = style(Gtk.Button(label=tr("Re-scan", "重新扫描")), "small-button")
        self.rescan_suites_btn.set_valign(Gtk.Align.CENTER)
        self.rescan_suites_btn.set_tooltip_text(tr("Re-scan installed pacman packages", "重新检测本机已安装的软件包"))
        self.rescan_suites_btn.connect("clicked", lambda _: self._refresh_suites_async())
        pack(self._overview_actions, self.rescan_suites_btn)
        pack(self._overview_top_row, self._overview_actions)

        # Uniform 3-column summary metric strip
        metrics_grid = Gtk.Grid(column_spacing=8, row_spacing=6, column_homogeneous=True)
        metrics_grid.set_hexpand(True)
        self._metric_ready_val, self._metric_ready_sub = self._make_metric_tile(
            metrics_grid, 0, tr("Ready suites", "已就绪套件"),
        )
        self._metric_pkgs_val, self._metric_pkgs_sub = self._make_metric_tile(
            metrics_grid, 1, tr("Installed packages", "已安装软件包"),
        )
        self._metric_missing_val, self._metric_missing_sub = self._make_metric_tile(
            metrics_grid, 2, tr("Missing / optional", "缺失 / 可选待装"),
        )
        pack(self.overview_banner, metrics_grid)

        self.overview_progress = style(Gtk.ProgressBar(), "metric-progress")
        self.overview_progress.set_hexpand(True)
        pack(self.overview_banner, self.overview_progress)

        # Quick filter pills + search entry
        self._suite_toolbar = Gtk.Box(
            orientation=Gtk.Orientation.VERTICAL if compact else Gtk.Orientation.HORIZONTAL,
            spacing=8,
        )
        pack(self.overview_banner, self._suite_toolbar)

        filter_bar = style(Gtk.Box(spacing=2), "omni-segmented")
        filter_bar.set_valign(Gtk.Align.CENTER)
        filter_bar.set_halign(Gtk.Align.START)
        for key, en, zh in (
            ("all", "All", "全部"),
            ("pending", "Pending", "待安装"),
            ("ready", "Ready", "已就绪"),
        ):
            btn = Gtk.ToggleButton(label=tr(en, zh))
            btn.set_valign(Gtk.Align.CENTER)
            btn.connect("toggled", self._on_filter_toggled, key)
            pack(filter_bar, btn)
            self.suite_filter_buttons[key] = btn
        self._sync_filter_buttons()
        self._filter_bar = filter_bar
        pack(self._suite_toolbar, filter_bar, not compact)

        self.suite_search_entry = style(Gtk.SearchEntry(), "suite-search-entry")
        self.suite_search_entry.set_placeholder_text(tr("Search suites or packages…", "搜索套件或软件包…"))
        self.suite_search_entry.set_valign(Gtk.Align.CENTER)
        self.suite_search_entry.set_width_chars(20)
        self.suite_search_entry.set_max_width_chars(28)
        self.suite_search_entry.set_hexpand(compact)
        self.suite_search_entry.connect("search-changed", self._on_suite_search_changed)
        set_accessible_name(self.suite_search_entry, tr("Filter suites or packages", "筛选套件或软件包"))
        pack(self._suite_toolbar, self.suite_search_entry, compact)

        # Inline scan error banner (hidden unless scan fails)
        self.suites_error_bar = style(Gtk.Box(spacing=10), "suite-error-bar")
        self.suites_error_bar.set_no_show_all(True)
        err_ic = icon("dialog-error-symbolic", 16)
        err_ic.set_valign(Gtk.Align.CENTER)
        pack(self.suites_error_bar, err_ic)
        self._suites_error_label = _safe_wrap_label("", "hint", max_chars=84)
        self._suites_error_label.set_valign(Gtk.Align.CENTER)
        pack(self.suites_error_bar, self._suites_error_label, True)
        retry_btn = style(Gtk.Button(label=tr("Retry", "重试")), "small-button")
        retry_btn.set_valign(Gtk.Align.CENTER)
        retry_btn.connect("clicked", lambda _: self._refresh_suites_async())
        pack(self.suites_error_bar, retry_btn)
        pack(page, self.suites_error_bar)

        # Empty filter/search state (hidden unless 0 suites match)
        self.suites_empty_card = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8), "suite-empty-card")
        self.suites_empty_card.set_no_show_all(True)
        self._suites_empty_label = wrap_label("", "hint")
        self._suites_empty_label.set_halign(Gtk.Align.CENTER)
        self._suites_empty_label.set_xalign(0.5)
        self._suites_empty_label.set_justify(Gtk.Justification.CENTER)
        pack(self.suites_empty_card, self._suites_empty_label)
        self._suites_empty_reset_btn = style(Gtk.Button(label=tr("Show all suites", "显示全部套件")), "small-button")
        self._suites_empty_reset_btn.set_halign(Gtk.Align.CENTER)
        self._suites_empty_reset_btn.connect("clicked", lambda _: self._reset_suite_filters())
        pack(self.suites_empty_card, self._suites_empty_reset_btn)
        pack(page, self.suites_empty_card)

        # Section 1: Core suites (full-width uniform grid sharing vertical axes)
        self._hero_section_label = _safe_wrap_label(tr("CORE DESKTOP SUITES", "核心桌面套件"), "section-title")
        self._hero_section_label.set_no_show_all(True)
        pack(page, self._hero_section_label)
        self.hero_suites_grid = Gtk.Grid(column_spacing=10, row_spacing=10)
        self.hero_suites_grid.set_hexpand(True)
        self.hero_suites_grid.set_no_show_all(True)
        pack(page, self.hero_suites_grid)

        # Section 2: Optional feature packs
        self._addon_section_label = _safe_wrap_label(tr("OPTIONAL FEATURE PACKS", "按需功能扩展包"), "section-title")
        self._addon_section_label.set_no_show_all(True)
        pack(page, self._addon_section_label)
        self.addon_suites_grid = Gtk.Grid(column_spacing=10, row_spacing=10)
        self.addon_suites_grid.set_hexpand(True)
        self.addon_suites_grid.set_no_show_all(True)
        pack(page, self.addon_suites_grid)

        # Section 3: Separated redundant legacy packages diagnostic card
        self._suites_redundant_badge = status_badge(tr("Clean", "整洁"), "ok")
        self.suites_redundant_card = bento_card(
            tr("REDUNDANT LEGACY PACKAGES", "可替代冗余软件检查"),
            tr(
                "Legacy tools already replaced by native Niri or Control Center features.",
                "检测已被 Niri 原生功能或控制中心替代的旧软件包，可按需安全卸载。",
            ),
            icon_name="user-trash-symbolic",
            header_extra=self._suites_redundant_badge,
        )
        self.suites_redundant_box = pack(
            self.suites_redundant_card,
            Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6),
        )
        pack(page, self.suites_redundant_card)

        self.render_suites()
        return page

    @staticmethod
    def _make_metric_tile(grid: Gtk.Grid, col: int, title: str) -> tuple[Gtk.Label, Gtk.Label]:
        tile = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2), "suite-metric-tile")
        tile.set_hexpand(True)
        pack(tile, _ellipsized_label(title, "suite-metric-label", max_chars=24))
        val = _ellipsized_label("—", "suite-metric-value", max_chars=20)
        pack(tile, val)
        sub = _ellipsized_label("", "suite-meta", max_chars=28)
        pack(tile, sub)
        grid.attach(tile, col, 0, 1, 1)
        return val, sub

    def _on_suites_size_allocate(self, _widget: Gtk.Widget, alloc) -> None:
        width = int(getattr(alloc, "width", 0) or 0)
        if width <= 1:
            return
        new_mode = _layout_mode_for_width(width)
        if new_mode == self._layout_mode or new_mode == self._pending_mode:
            return
        self._pending_mode = new_mode
        if self._resize_idle_id:
            GLib.source_remove(self._resize_idle_id)
            self._resize_idle_id = 0
        self._resize_idle_id = GLib.idle_add(self._flush_layout_mode)

    def _flush_layout_mode(self) -> bool:
        self._resize_idle_id = 0
        mode = self._pending_mode
        self._pending_mode = None
        if not mode or mode == self._layout_mode or not widget_alive(self):
            return False
        self._apply_layout_mode(mode)
        return False

    def _apply_layout_mode(self, mode: str) -> None:
        self._layout_mode = mode
        compact = mode == "compact"
        cols = 2 if mode == "wide" else 1

        self._overview_top_row.set_orientation(
            Gtk.Orientation.VERTICAL if compact else Gtk.Orientation.HORIZONTAL
        )
        self._overview_actions.set_halign(Gtk.Align.START if compact else Gtk.Align.END)

        self._suite_toolbar.set_orientation(
            Gtk.Orientation.VERTICAL if compact else Gtk.Orientation.HORIZONTAL
        )
        self._suite_toolbar.child_set_property(self._filter_bar, "expand", not compact)
        self._suite_toolbar.child_set_property(self._filter_bar, "fill", not compact)
        self._suite_toolbar.child_set_property(self.suite_search_entry, "expand", compact)
        self._suite_toolbar.child_set_property(self.suite_search_entry, "fill", compact)
        self.suite_search_entry.set_hexpand(compact)

        for header_row, right_group, badge, action_slot in self._suite_header_rows:
            if not widget_alive(header_row) or not widget_alive(right_group):
                continue
            header_row.set_orientation(
                Gtk.Orientation.VERTICAL if compact else Gtk.Orientation.HORIZONTAL
            )
            right_group.set_halign(Gtk.Align.FILL if compact else Gtk.Align.END)
            right_group.set_hexpand(compact)
            if widget_alive(badge):
                badge.set_halign(Gtk.Align.START if compact else Gtk.Align.FILL)
            if widget_alive(action_slot):
                action_slot.set_hexpand(compact)
                right_group.child_set_property(action_slot, "expand", compact)
                right_group.child_set_property(action_slot, "fill", compact)

        for flow in self._suite_pkg_flows:
            if widget_alive(flow):
                flow.set_max_children_per_line(cols)

    def _sync_filter_buttons(self) -> None:
        self._filter_guard = True
        try:
            for key, btn in self.suite_filter_buttons.items():
                active = key == self._suite_filter
                btn.set_active(active)
                ctx = btn.get_style_context()
                (ctx.add_class if active else ctx.remove_class)("active")
        finally:
            self._filter_guard = False

    def _on_filter_toggled(self, btn: Gtk.ToggleButton, key: str) -> None:
        if self._filter_guard:
            return
        if not btn.get_active():
            if self._suite_filter == key:
                self._sync_filter_buttons()
            return
        self.set_suite_filter(key)

    def set_suite_filter(self, key: str) -> None:
        if key not in ("all", "pending", "ready"):
            return
        self._suite_filter = key
        self._sync_filter_buttons()
        if self._last_installed_pkgs is not None:
            self.render_suites(
                installed_pkgs=self._last_installed_pkgs,
                redundant_pkgs=self._last_redundant_pkgs,
            )

    def _on_suite_search_changed(self, entry: Gtk.SearchEntry) -> None:
        new_query = (entry.get_text() or "").strip().lower()
        if new_query == self._suite_query:
            return
        self._suite_query = new_query
        if self._last_installed_pkgs is not None:
            self.render_suites(
                installed_pkgs=self._last_installed_pkgs,
                redundant_pkgs=self._last_redundant_pkgs,
            )

    def _reset_suite_filters(self) -> None:
        self._suite_filter = "all"
        self._suite_query = ""
        self._sync_filter_buttons()
        if self.suite_search_entry.get_text():
            self.suite_search_entry.set_text("")
        if self._last_installed_pkgs is not None:
            self.render_suites(
                installed_pkgs=self._last_installed_pkgs,
                redundant_pkgs=self._last_redundant_pkgs,
            )

    def _set_suites_error(self, message: str) -> None:
        self._suites_scan_error = (message or "").strip()
        if self._suites_scan_error:
            self._suites_error_label.set_text(self._suites_scan_error)
            self.suites_error_bar.set_no_show_all(False)
            self.suites_error_bar.show_all()
            self.suites_error_bar.set_no_show_all(True)
        else:
            self._suites_error_label.set_text("")
            self.suites_error_bar.hide()

    def render_suites_error(self, message: str) -> None:
        """Display an explicit scan/offline error inside the Software Suites tab."""
        self._set_suites_error(message or tr("Unable to scan local pacman database.", "无法扫描本地 Pacman 软件包数据库。"))
        self._set_badge_state(self.overview_status_badge, tr("Scan error", "扫描异常"), "err")

    @staticmethod
    def _set_badge_state(badge: Gtk.Label, label_text: str, kind: str) -> None:
        badge.set_text(label_text)
        ctx = badge.get_style_context()
        for cls in ("ok", "warn", "err", "info"):
            ctx.remove_class(cls)
        if kind:
            ctx.add_class(kind)

    @staticmethod
    def _set_metric_tone(lbl: Gtk.Label, tone: str) -> None:
        ctx = lbl.get_style_context()
        for cls in ("ok", "warn"):
            ctx.remove_class(cls)
        if tone:
            ctx.add_class(tone)

    def _update_overview_banner(self, overview: dict) -> None:
        ready = overview["suites_ready"]
        total = overview["suites_total"]
        pending = overview["suites_pending"]
        u_inst = overview["unique_installed"]
        u_total = overview["unique_total"]
        u_miss = overview["unique_missing"]
        m_req = overview["missing_required"]
        m_opt = overview["missing_optional"]
        all_ready = overview["all_ready"]

        bctx = self.overview_banner.get_style_context()
        ic_ctx = self._overview_icon_wrap.get_style_context()
        pctx = self.overview_progress.get_style_context()
        if all_ready:
            bctx.add_class("all-ready")
            ic_ctx.add_class("ok")
            pctx.add_class("suite-progress-ok")
            self._overview_icon_img.set_from_icon_name("object-select-symbolic", Gtk.IconSize.BUTTON)
            self._overview_icon_img.set_pixel_size(16)
            self._set_badge_state(
                self.overview_status_badge,
                tr("✓ All suites ready", "✓ 全部套件已就绪"),
                "ok",
            )
        else:
            bctx.remove_class("all-ready")
            ic_ctx.remove_class("ok")
            pctx.remove_class("suite-progress-ok")
            self._overview_icon_img.set_from_icon_name("system-software-install-symbolic", Gtk.IconSize.BUTTON)
            self._overview_icon_img.set_pixel_size(16)
            if u_inst == 0:
                self._set_badge_state(
                    self.overview_status_badge,
                    tr("Not installed", "尚未安装套件"),
                    "warn",
                )
            else:
                self._set_badge_state(
                    self.overview_status_badge,
                    tr(f"{u_miss} packages missing", f"缺 {u_miss} 项软件包"),
                    "warn",
                )

        if self._suites_scan_error:
            self._set_badge_state(self.overview_status_badge, tr("Scan error", "扫描异常"), "err")

        self._metric_ready_val.set_text(f"{ready} / {total}")
        self._set_metric_tone(self._metric_ready_val, "ok" if all_ready else ("warn" if ready == 0 else ""))
        self._metric_ready_sub.set_text(
            tr("All suites complete", "全部套件均已完整")
            if all_ready
            else tr(f"{pending} pending", f"{pending} 个待补装")
        )

        pct = round((u_inst / u_total) * 100) if u_total else 100
        self._metric_pkgs_val.set_text(f"{u_inst} / {u_total}")
        self._set_metric_tone(self._metric_pkgs_val, "ok" if u_miss == 0 else "")
        src_summary = _DOT_SEP.join((
            tr(f"Repo {overview['unique_repo']}", f"官方 {overview['unique_repo']}"),
            f"AUR {overview['unique_aur']}",
            f"{pct}%",
        ))
        self._metric_pkgs_sub.set_text(src_summary)

        self._metric_missing_val.set_text(str(u_miss))
        self._set_metric_tone(self._metric_missing_val, "ok" if u_miss == 0 else "warn")
        if u_miss == 0:
            self._metric_missing_sub.set_text(tr("Nothing missing", "无缺失依赖"))
        else:
            self._metric_missing_sub.set_text(
                _DOT_SEP.join((
                    tr(f"Core {m_req}", f"核心 {m_req}"),
                    tr(f"Optional {m_opt}", f"可选 {m_opt}"),
                ))
            )

        frac = (u_inst / u_total) if u_total else 1.0
        self.overview_progress.set_fraction(max(0.0, min(1.0, frac)))

        self.suite_filter_buttons["all"].set_label(tr(f"All ({total})", f"全部 ({total})"))
        self.suite_filter_buttons["pending"].set_label(tr(f"Pending ({pending})", f"待安装 ({pending})"))
        self.suite_filter_buttons["ready"].set_label(tr(f"Ready ({ready})", f"已就绪 ({ready})"))

    def _sync_expand_all_button(self) -> None:
        toggles = [
            btn
            for sections in self.suite_disclosures.values()
            for btn in sections.values()
            if widget_alive(btn)
        ]
        if not toggles:
            self.toggle_expand_all_btn.set_sensitive(False)
            self.toggle_expand_all_btn.set_label(tr("Expand all", "展开全部"))
            self._expand_all_active = False
            return
        self.toggle_expand_all_btn.set_sensitive(True)
        all_open = all(btn.get_active() for btn in toggles)
        self._expand_all_active = all_open
        if all_open:
            self.toggle_expand_all_btn.set_label(tr("Collapse ready", "收起已就绪"))
        else:
            self.toggle_expand_all_btn.set_label(tr("Expand all", "展开全部"))

    def _toggle_expand_all(self) -> None:
        target_open = not self._expand_all_active
        for sid, sections in self.suite_disclosures.items():
            card = self.suite_cards.get(sid)
            is_partial = bool(getattr(card, "_suite_is_partial", False))
            for kind, btn in sections.items():
                if not widget_alive(btn):
                    continue
                if target_open:
                    if not btn.get_active():
                        btn.set_active(True)
                else:
                    # Keep partial suites' missing packages visible; collapse installed & ready suites.
                    keep_open = is_partial and kind == "missing"
                    if btn.get_active() != keep_open:
                        btn.set_active(keep_open)
        self._sync_expand_all_button()

    def _make_package_tile(
        self,
        item: dict,
        src_group: Gtk.SizeGroup,
        tier_group: Gtk.SizeGroup,
    ) -> Gtk.FlowBoxChild:
        tile = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2), "suite-pkg-tile")
        tile.set_hexpand(True)

        top = Gtk.Box(spacing=6)
        installed = bool(item["installed"])
        mark = style(
            Gtk.Label(label="✓" if installed else "○"),
            "suite-pkg-mark-ok" if installed else "suite-pkg-mark-miss",
        )
        mark.set_valign(Gtk.Align.CENTER)
        pack(top, mark)

        name_lbl = _ellipsized_label(item["package"], "suite-pkg-name", max_chars=28)
        name_lbl.set_valign(Gtk.Align.CENTER)
        name_lbl.set_hexpand(True)
        pack(top, name_lbl, True)

        is_aur = item["source"] == "aur"
        src_text = "AUR" if is_aur else tr("Repo", "官方")
        src_tag = style(Gtk.Label(label=src_text, xalign=0.5), "suite-pkg-tag")
        if is_aur:
            src_tag.get_style_context().add_class("aur")
        src_tag.set_valign(Gtk.Align.CENTER)
        src_group.add_widget(src_tag)
        pack(top, src_tag)

        is_req = bool(item["required"])
        tier_text = tr("Core", "必需") if is_req else tr("Opt", "可选")
        tier_tag = style(Gtk.Label(label=tier_text, xalign=0.5), "suite-pkg-tag")
        if is_req:
            tier_tag.get_style_context().add_class("req")
        tier_tag.set_valign(Gtk.Align.CENTER)
        tier_group.add_widget(tier_tag)
        pack(top, tier_tag)
        pack(tile, top)

        role = item.get("role") or ""
        if role:
            role_lbl = _ellipsized_label(role, "suite-pkg-role", max_chars=56)
            role_lbl.set_margin_start(14)
            role_lbl.set_hexpand(True)
            pack(tile, role_lbl)

        status_txt = tr("Installed", "已安装") if installed else tr("Missing", "待安装")
        tip_head = _DOT_SEP.join((item["package"], status_txt, src_text, tier_text))
        tile.set_tooltip_text(f"{tip_head}\n{role}" if role else tip_head)

        child = Gtk.FlowBoxChild()
        child.set_can_focus(False)
        child.set_hexpand(True)
        child.add(tile)
        return child

    def _build_disclosure_section(
        self,
        items: list[dict],
        *,
        label_closed: str,
        label_open: str,
        badge_text: str,
        badge_kind: str,
        expanded: bool,
        preview_limit: int | None = None,
    ) -> tuple[Gtk.Box, Gtk.ToggleButton]:
        wrapper = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=5)
        wrapper.set_hexpand(True)

        toggle = style(Gtk.ToggleButton(), "suite-disclosure-btn")
        toggle.set_relief(Gtk.ReliefStyle.NONE)
        toggle.set_hexpand(True)
        inner = Gtk.Box(spacing=8)
        arrow_lbl = Gtk.Label(label="▾" if expanded else "▸")
        arrow_lbl.set_valign(Gtk.Align.CENTER)
        pack(inner, arrow_lbl)
        text_lbl = _ellipsized_label(label_open if expanded else label_closed, max_chars=60)
        text_lbl.set_valign(Gtk.Align.CENTER)
        text_lbl.set_hexpand(True)
        pack(inner, text_lbl, True)
        cnt_badge = status_badge(badge_text, badge_kind)
        cnt_badge.set_valign(Gtk.Align.CENTER)
        pack(inner, cnt_badge)
        toggle.add(inner)
        set_accessible_name(toggle, label_closed)
        pack(wrapper, toggle)

        panel_box = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6), "suite-pkg-panel")
        panel_box.set_hexpand(True)
        panel_box.set_no_show_all(True)
        pack(wrapper, panel_box)

        state = {"built": False, "shown_all": False}
        src_group = Gtk.SizeGroup(mode=Gtk.SizeGroupMode.HORIZONTAL)
        tier_group = Gtk.SizeGroup(mode=Gtk.SizeGroupMode.HORIZONTAL)

        def _populate(limit: int | None) -> None:
            clear_container(panel_box)
            flow = style(Gtk.FlowBox(), "suite-pkg-flow")
            flow.set_homogeneous(True)
            flow.set_selection_mode(Gtk.SelectionMode.NONE)
            flow.set_activate_on_single_click(False)
            flow.set_min_children_per_line(1)
            flow.set_max_children_per_line(2 if self._layout_mode == "wide" else 1)
            flow.set_row_spacing(5)
            flow.set_column_spacing(6)
            flow.set_hexpand(True)
            flow.set_valign(Gtk.Align.START)
            self._suite_pkg_flows.append(flow)

            subset = items if (limit is None or len(items) <= limit) else items[:limit]
            for entry in subset:
                flow.add(self._make_package_tile(entry, src_group, tier_group))
            pack(panel_box, flow)

            remaining = len(items) - len(subset)
            state["built"] = True
            state["shown_all"] = remaining == 0
            if remaining > 0:
                more_btn = style(
                    Gtk.Button(
                        label=tr(
                            f"Show all {len(items)} packages ({remaining} more)",
                            f"展开全部 {len(items)} 项（还有 {remaining} 项）",
                        )
                    ),
                    "flat",
                )
                more_btn.set_halign(Gtk.Align.START)

                def _show_rest(_b):
                    for extra in items[len(subset):]:
                        flow.add(self._make_package_tile(extra, src_group, tier_group))
                    flow.show_all()
                    more_btn.destroy()
                    state["shown_all"] = True

                more_btn.connect("clicked", _show_rest)
                pack(panel_box, more_btn)

        def _apply_expanded(is_open: bool, *, use_limit: int | None) -> None:
            arrow_lbl.set_text("▾" if is_open else "▸")
            text_lbl.set_text(label_open if is_open else label_closed)
            if is_open:
                if not state["built"]:
                    _populate(use_limit)
                panel_box.set_no_show_all(False)
                panel_box.show_all()
                panel_box.set_no_show_all(True)
            else:
                panel_box.hide()

        def _on_toggled(btn: Gtk.ToggleButton) -> None:
            _apply_expanded(btn.get_active(), use_limit=None)
            self._sync_expand_all_button()

        toggle.set_active(expanded)
        _apply_expanded(expanded, use_limit=preview_limit)
        toggle.connect("toggled", _on_toggled)
        return wrapper, toggle

    def _suite_matches(self, st: dict, items: list[dict]) -> tuple[bool, list[dict]]:
        if self._suite_filter == "pending" and st["all_installed"]:
            return False, items
        if self._suite_filter == "ready" and not st["all_installed"]:
            return False, items
        query = self._suite_query
        if not query:
            return True, items
        hay = f"{st['id']} {st['title']} {st['subtitle']} {st['title_en']} {st['title_zh']}".lower()
        if query in hay:
            return True, items
        matched = [
            it for it in items
            if query in it["package"].lower() or query in (it.get("role") or "").lower()
        ]
        return bool(matched), matched

    def _make_suite_card(
        self,
        st: dict,
        items: list[dict],
        *,
        hero: bool,
        query_active: bool,
    ) -> Gtk.Box:
        suite_id = st["id"]
        all_installed = bool(st["all_installed"])
        is_partial = (not all_installed) and st["installed_count"] > 0
        compact = self._layout_mode == "compact"

        card = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8), "card")
        cctx = card.get_style_context()
        cctx.add_class("suite-card")
        if hero:
            cctx.add_class(f"suite-card-{suite_id}")
        cctx.add_class("suite-card-ready" if all_installed else "suite-card-pending")
        card.set_hexpand(True)
        card.set_halign(Gtk.Align.FILL)
        card.set_valign(Gtk.Align.START)
        card._suite_is_partial = is_partial

        # Header: icon + title/subtitle/meta on left; aligned badge + action slot on right
        header_row = Gtk.Box(
            orientation=Gtk.Orientation.VERTICAL if compact else Gtk.Orientation.HORIZONTAL,
            spacing=10,
        )
        header_row.set_hexpand(True)
        pack(card, header_row)

        left_group = Gtk.Box(spacing=10)
        left_group.set_hexpand(True)
        left_group.set_valign(Gtk.Align.START)

        ic_wrap = style(Gtk.Box(), "suite-icon-wrap")
        if all_installed:
            ic_wrap.get_style_context().add_class("ok")
        ic_wrap.set_valign(Gtk.Align.START)
        ic_name = st.get("icon") or "system-software-install-symbolic"
        ic_wrap.add(icon(ic_name, 16))
        pack(left_group, ic_wrap)

        text_col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
        text_col.set_hexpand(True)

        title_lbl = _ellipsized_label(st["title"], "suite-title", max_chars=48)
        title_lbl.set_tooltip_text(st["title"])
        title_lbl.set_hexpand(True)
        pack(text_col, title_lbl)

        sub_lbl = _safe_wrap_label(st["subtitle"], "hint", max_chars=84)
        sub_lbl.set_hexpand(True)
        pack(text_col, sub_lbl)

        repo_n = len(st["repo"])
        aur_n = len(st["aur"])
        if all_installed:
            meta_parts = [tr(f"Official {repo_n}", f"官方源 {repo_n} 项")]
            if aur_n:
                meta_parts.append(tr(f"AUR {aur_n}", f"AUR {aur_n} 项"))
            meta_text = _DOT_SEP.join(meta_parts)
        else:
            miss_r = len(st["missing_repo"])
            miss_a = len(st["missing_aur"])
            meta_text = _DOT_SEP.join((
                tr(f"Official {repo_n} ({miss_r} missing)", f"官方源 {repo_n} 项（缺 {miss_r}）"),
                tr(f"AUR {aur_n} ({miss_a} missing)", f"AUR {aur_n} 项（缺 {miss_a}）"),
            ))
        meta_lbl = _ellipsized_label(meta_text, "suite-meta", max_chars=64)
        meta_lbl.set_tooltip_text(meta_text)
        pack(text_col, meta_lbl)

        pack(left_group, text_col, True)
        pack(header_row, left_group, True)

        right_group = Gtk.Box(spacing=8)
        right_group.set_valign(Gtk.Align.CENTER)
        right_group.set_halign(Gtk.Align.FILL if compact else Gtk.Align.END)
        right_group.set_hexpand(compact)

        if all_installed:
            badge_str = _DOT_SEP.join((
                f"{st['installed_count']}/{st['total']}",
                tr("All installed", "已全部安装"),
            ))
            badge = status_badge(badge_str, "ok")
        else:
            badge_str = _DOT_SEP.join((
                f"{st['installed_count']}/{st['total']}",
                tr(f"{st['missing_count']} missing", f"缺 {st['missing_count']} 项"),
            ))
            badge = status_badge(badge_str, "warn")
        badge.set_xalign(0.5)
        badge.set_halign(Gtk.Align.START if compact else Gtk.Align.FILL)
        badge.set_valign(Gtk.Align.CENTER)
        self._badge_size_group.add_widget(badge)
        self.suite_status_badges[suite_id] = badge
        pack(right_group, badge, False)

        action_slot = Gtk.Box(spacing=6)
        action_slot.set_valign(Gtk.Align.CENTER)
        action_slot.set_halign(Gtk.Align.END)
        action_slot.set_hexpand(compact)
        self._action_size_group.add_widget(action_slot)
        self.suite_action_slots[suite_id] = action_slot

        if not all_installed:
            btn_lbl = tr(f"Install ({st['missing_count']})", f"安装缺失 ({st['missing_count']})")
            install_btn = style(
                Gtk.Button(label=btn_lbl),
                "accent-button" if suite_id == "full" else "small-button",
            )
            install_btn.set_valign(Gtk.Align.CENTER)
            install_btn.set_hexpand(True)
            preview_cmd = software_deps.build_install_command_preview(st["missing_repo"], st["missing_aur"])
            install_btn.set_tooltip_text(preview_cmd)
            install_btn.connect("clicked", lambda _b, s=st: self._run_suite_install(s))
            pack(action_slot, install_btn, True)
            self.suite_install_buttons[suite_id] = install_btn

            copy_btn = style(Gtk.Button(), "flat")
            copy_btn.get_style_context().add_class("suite-icon-btn")
            copy_btn.set_valign(Gtk.Align.CENTER)
            copy_btn.add(icon("edit-copy-symbolic", 14))
            copy_tip = tr("Copy install command", "复制安装命令")
            copy_btn.set_tooltip_text(copy_tip)
            set_accessible_name(copy_btn, copy_tip)
            copy_btn.connect("clicked", lambda _b, cmd=preview_cmd: self._copy_cmd(cmd))
            pack(action_slot, copy_btn)
        else:
            self.suite_install_buttons[suite_id] = None
            ready_pill = style(Gtk.Label(label=tr("✓ Installed", "✓ 已安装"), xalign=0.5), "suite-ready-pill")
            ready_pill.set_valign(Gtk.Align.CENTER)
            ready_pill.set_hexpand(True)
            pack(action_slot, ready_pill, True)

            manifest_text = " ".join(sorted(list(st["repo"]) + list(st["aur"])))
            copy_list_btn = style(Gtk.Button(), "flat")
            copy_list_btn.get_style_context().add_class("suite-icon-btn")
            copy_list_btn.set_valign(Gtk.Align.CENTER)
            copy_list_btn.add(icon("edit-copy-symbolic", 14))
            list_tip = tr("Copy package list", "复制软件包清单")
            copy_list_btn.set_tooltip_text(list_tip)
            set_accessible_name(copy_list_btn, list_tip)
            copy_list_btn.connect(
                "clicked",
                lambda _b, txt=manifest_text: copy_to_clipboard(
                    self.panel,
                    txt,
                    tr("Package list copied to clipboard", "软件包清单已复制到剪贴板"),
                ),
            )
            pack(action_slot, copy_list_btn)

        pack(right_group, action_slot, compact)
        pack(header_row, right_group, False)
        self._suite_header_rows.append((header_row, right_group, badge, action_slot))

        # Subtle thin progress bar
        bar = style(Gtk.ProgressBar(), "metric-progress")
        if all_installed:
            bar.get_style_context().add_class("suite-progress-ok")
        frac = (st["installed_count"] / st["total"]) if st["total"] else 1.0
        bar.set_fraction(max(0.0, min(1.0, frac)))
        bar.set_hexpand(True)
        pack(card, bar)

        # Disclosure sections:
        # - 100% installed: collapsed by default
        # - Partially installed: missing packages first (expanded by default), installed collapsed below
        # - 0% installed: missing packages collapsed by default (expanded on click / search)
        missing_items = [it for it in items if not it["installed"]]
        installed_items = [it for it in items if it["installed"]]
        disclosures: dict[str, Gtk.ToggleButton] = {}

        if all_installed:
            n = len(installed_items)
            sec, tbtn = self._build_disclosure_section(
                installed_items,
                label_closed=tr(f"View {n} installed packages", f"查看已安装的 {n} 个软件包"),
                label_open=tr(f"Hide {n} installed packages", f"收起已安装的 {n} 个软件包"),
                badge_text=tr(f"{n} ready", f"{n} 项已装"),
                badge_kind="ok",
                expanded=query_active or self._expand_all_active,
            )
            pack(card, sec)
            disclosures["installed"] = tbtn
        else:
            if missing_items:
                mn = len(missing_items)
                auto_expand = is_partial or query_active or self._expand_all_active
                limit = _DEFAULT_MISSING_PREVIEW if (is_partial and not query_active and not self._expand_all_active) else None
                sec_m, tbtn_m = self._build_disclosure_section(
                    missing_items,
                    label_closed=tr(f"View {mn} missing packages", f"查看待安装的 {mn} 个软件包"),
                    label_open=tr(f"Missing packages ({mn})", f"待安装软件包（{mn} 项）"),
                    badge_text=tr(f"{mn} missing", f"缺 {mn} 项"),
                    badge_kind="warn",
                    expanded=auto_expand,
                    preview_limit=limit,
                )
                pack(card, sec_m)
                disclosures["missing"] = tbtn_m
            if installed_items:
                ins_n = len(installed_items)
                sec_i, tbtn_i = self._build_disclosure_section(
                    installed_items,
                    label_closed=tr(f"View {ins_n} installed packages", f"查看已安装的 {ins_n} 个软件包"),
                    label_open=tr(f"Hide {ins_n} installed packages", f"收起已安装的 {ins_n} 个软件包"),
                    badge_text=tr(f"{ins_n} installed", f"{ins_n} 项已装"),
                    badge_kind="ok",
                    expanded=query_active or self._expand_all_active,
                )
                pack(card, sec_i)
                disclosures["installed"] = tbtn_i

        self.suite_disclosures[suite_id] = disclosures
        self.suite_cards[suite_id] = card
        return card

    def render_suites(
        self,
        *,
        installed_pkgs: set[str] | None = None,
        redundant_pkgs: list[dict] | None = None,
    ):
        _reset_grid(self.hero_suites_grid)
        _reset_grid(self.addon_suites_grid)
        self.suite_cards.clear()
        self.suite_install_buttons.clear()
        self.suite_status_badges.clear()
        self.suite_action_slots.clear()
        self.suite_disclosures.clear()
        self._suite_header_rows.clear()
        self._suite_pkg_flows.clear()
        self._badge_size_group = Gtk.SizeGroup(mode=Gtk.SizeGroupMode.HORIZONTAL)
        self._action_size_group = Gtk.SizeGroup(mode=Gtk.SizeGroupMode.HORIZONTAL)
        self._set_suites_error("")

        pkgs = software_deps.installed_pacman_packages() if installed_pkgs is None else set(installed_pkgs)
        self._last_installed_pkgs = pkgs
        overview = software_deps.suites_overview(installed_pkgs=pkgs)
        statuses = overview["suites"]
        catalog = overview["catalog"]
        self._update_overview_banner(overview)

        query_active = bool(self._suite_query)
        hero_row = 0
        for sid in software_deps.HERO_SUITE_IDS:
            st = statuses[sid]
            all_items = software_deps.suite_package_items(st, catalog=catalog)
            matched, display_items = self._suite_matches(st, all_items)
            if not matched:
                self.suite_install_buttons[sid] = None
                continue
            card = self._make_suite_card(st, display_items, hero=True, query_active=query_active)
            self.hero_suites_grid.attach(card, 0, hero_row, 1, 1)
            hero_row += 1

        addon_row = 0
        for sid in software_deps.ADDON_SUITE_IDS:
            st = statuses[sid]
            all_items = software_deps.suite_package_items(st, catalog=catalog)
            matched, display_items = self._suite_matches(st, all_items)
            if not matched:
                self.suite_install_buttons[sid] = None
                continue
            card = self._make_suite_card(st, display_items, hero=False, query_active=query_active)
            self.addon_suites_grid.attach(card, 0, addon_row, 1, 1)
            addon_row += 1

        for lbl, grid, count in (
            (self._hero_section_label, self.hero_suites_grid, hero_row),
            (self._addon_section_label, self.addon_suites_grid, addon_row),
        ):
            if count > 0:
                lbl.set_no_show_all(False)
                lbl.show()
                lbl.set_no_show_all(True)
                grid.set_no_show_all(False)
                grid.show_all()
                grid.set_no_show_all(True)
            else:
                lbl.hide()
                grid.hide()

        if hero_row == 0 and addon_row == 0:
            if query_active:
                self._suites_empty_label.set_text(
                    tr(
                        f"No suites or packages match “{self._suite_query}”.",
                        f"未找到匹配“{self._suite_query}”的套件或软件包。",
                    )
                )
                self._suites_empty_reset_btn.set_label(tr("Clear search", "清除搜索"))
            elif self._suite_filter == "pending":
                self._suites_empty_label.set_text(
                    tr(
                        "✓ All software suites are fully installed. No missing packages remain.",
                        "✓ 所有软件套件均已完整安装，当前没有待补装的软件包。",
                    )
                )
                self._suites_empty_reset_btn.set_label(tr("Show all suites", "显示全部套件"))
            else:
                self._suites_empty_label.set_text(
                    tr(
                        "No suites are fully installed yet.",
                        "当前尚无已全部安装完成的软件套件。",
                    )
                )
                self._suites_empty_reset_btn.set_label(tr("Show all suites", "显示全部套件"))
            self.suites_empty_card.set_no_show_all(False)
            self.suites_empty_card.show_all()
            self.suites_empty_card.set_no_show_all(True)
        else:
            self.suites_empty_card.hide()

        if redundant_pkgs is None:
            redundant = software_deps.detect_redundant_packages(installed_pkgs=pkgs)
        else:
            redundant = [r for r in redundant_pkgs if isinstance(r, dict)]
        self._last_redundant_pkgs = redundant
        self._render_suites_redundant(redundant)
        self._sync_expand_all_button()

    def _populate_redundant_box(self, box: Gtk.Box, redundant: list[dict]) -> None:
        clear_container(box)
        if not redundant:
            pack(
                box,
                _safe_wrap_label(
                    tr(
                        "No redundant legacy packages are installed.",
                        "未检测到已被原生功能替代的冗余旧软件包。",
                    ),
                    "hint",
                ),
            )
            return

        for item in redundant:
            col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
            col._row_expand = True
            col.set_hexpand(True)
            pkg_name = str(item.get("package") or "")
            pkg_lbl = _ellipsized_label(pkg_name, "suite-pkg-name", max_chars=36)
            pkg_lbl.set_tooltip_text(pkg_name)
            pack(col, pkg_lbl)
            pack(col, _safe_wrap_label(tr("Replaced by: ", "已替代为：") + str(item.get("replaced_by") or ""), "hint"))
            badge = status_badge(tr("Redundant", "可清理"), "warn")
            badge.set_valign(Gtk.Align.CENTER)
            pack(box, data_row(col, badge))

        pkg_names = [str(r.get("package") or "") for r in redundant if r.get("package")]
        if pkg_names:
            cmd_preview = software_deps.build_cleanup_command_preview(pkg_names)
            act_row = Gtk.Box(spacing=8)
            act_row.set_margin_top(4)
            clean_btn = style(
                Gtk.Button(
                    label=tr(
                        f"Remove {len(pkg_names)} redundant packages (terminal)",
                        f"在终端安全卸载 {len(pkg_names)} 项冗余软件",
                    )
                ),
                "accent-button",
            )
            clean_btn.set_valign(Gtk.Align.CENTER)
            clean_btn.set_tooltip_text(cmd_preview)
            clean_btn.connect(
                "clicked",
                lambda _b, ps=pkg_names: self.panel.launch_external(
                    software_deps.run_terminal_cleanup(ps, title=tr("Clean Redundant Packages", "清理冗余旧软件包"))
                ),
            )
            pack(act_row, clean_btn, True)

            copy_btn = style(Gtk.Button(), "flat")
            copy_btn.get_style_context().add_class("suite-icon-btn")
            copy_btn.set_valign(Gtk.Align.CENTER)
            copy_btn.add(icon("edit-copy-symbolic", 14))
            copy_tip = tr("Copy cleanup command", "复制清理命令")
            copy_btn.set_tooltip_text(copy_tip)
            set_accessible_name(copy_btn, copy_tip)
            copy_btn.connect("clicked", lambda _b, cmd=cmd_preview: self._copy_cmd(cmd))
            pack(act_row, copy_btn)
            pack(box, act_row)

    def _render_suites_redundant(self, redundant: list[dict]) -> None:
        self._populate_redundant_box(self.suites_redundant_box, redundant)
        if not redundant:
            self._set_badge_state(self._suites_redundant_badge, tr("✓ Clean", "✓ 无冗余"), "ok")
        else:
            n = len(redundant)
            self._set_badge_state(
                self._suites_redundant_badge,
                tr(f"{n} removable", f"{n} 项可清理"),
                "warn",
            )
        self.suites_redundant_box.show_all()

    def _run_suite_install(self, st: dict):
        try:
            cmd = software_deps.run_terminal_install(st["missing_repo"], st["missing_aur"], title=st["title"])
        except (ValueError, RuntimeError) as err:
            self.panel.feedback(str(err))
            return
        self.panel.launch_external(cmd)
        self.panel.feedback(tr(f"Opened terminal installer for {st['title']}", f"已在终端启动安装：{st['title']}"))

    def suspend(self):
        self._gate.invalidate()
        self._suites_gate.invalidate()
        if self._resize_idle_id:
            sid = self._resize_idle_id
            self._resize_idle_id = 0
            GLib.source_remove(sid)
        self._pending_mode = None
        self.busy = False

    def _refresh_suites_async(self):
        token = self._suites_gate.next()
        btn = getattr(self, "rescan_suites_btn", None)
        set_widgets_sensitive((btn,), False)

        def _scan():
            pkgs = software_deps.installed_pacman_packages()
            redundant = software_deps.detect_redundant_packages(installed_pkgs=pkgs)
            return pkgs, redundant

        def _done(result):
            if not self._suites_gate.is_current(token) or not widget_alive(self, self.panel):
                return
            set_widgets_sensitive((btn,), True)
            if isinstance(result, tuple) and len(result) == 2:
                pkgs, redundant = result
            else:
                pkgs, redundant = result, None
            self.render_suites(installed_pkgs=pkgs, redundant_pkgs=redundant)

        def _failed(err):
            if not self._suites_gate.is_current(token) or not widget_alive(self, self.panel):
                return
            set_widgets_sensitive((btn,), True)
            msg = str(err)
            self.render_suites_error(msg)
            self._set_notice(msg)

        self.panel.work(_scan, _done, _failed)

    def _copy_cmd(self, cmd: str):
        copy_to_clipboard(self.panel, cmd, tr("Command copied to clipboard", "命令已复制到剪贴板"))

    def _build_pacman(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))

        left = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self.check_btn = style(Gtk.Button(label=tr("Check updates", "检查更新")), "accent-button")
        self.check_btn.set_valign(Gtk.Align.CENTER)
        self.check_btn.connect("clicked", lambda _: self.refresh(check_updates=True))
        pkg_card = bento_card(
            tr("ARCH PACKAGES & CACHE", "ARCH 软件包与缓存"),
            icon_name="system-software-install-symbolic",
            live=True,
            header_extra=self.check_btn,
        )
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

        maint_card = bento_card(
            tr("DESKTOP MAINTENANCE", "桌面维护与自检"),
            icon_name="preferences-system-symbolic",
            live=True,
        )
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
        cleanup = bento_card(
            tr("REDUNDANT SOFTWARE CLEANUP", "可替代冗余软件清理"),
            tr(
                "Legacy packages already replaced by Niri and Selandia Control Center",
                "以下旧工具已被 Niri 原生功能或控制中心替代，可安全卸载释放空间",
            ),
            icon_name="user-trash-symbolic",
            live=True,
        )
        self.redundant_box = pack(cleanup, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        grid_add(grid, cleanup)
        return page

    def _build_containers(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))

        dref = style(Gtk.Button(label=tr("Refresh", "刷新")), "small-button")
        dref.set_valign(Gtk.Align.CENTER)
        dref.connect("clicked", lambda _: self.refresh(check_updates=False))
        docker_card = bento_card(
            tr("DOCKER CONTAINERS", "DOCKER 容器管理"),
            icon_name="applications-engineering-symbolic",
            live=True,
            header_extra=dref,
        )
        self.docker_box = pack(docker_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        grid_add(grid, docker_card)

        other_col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        pod_card = bento_card(
            tr("PODMAN & DISTROBOX SUBSYSTEMS", "Podman 无 Root 容器与 Distrobox"),
            tr(
                "Run isolated Ubuntu, Fedora or Debian container environments",
                "运行隔离的 Ubuntu、Fedora 或 Debian 开发容器并导出应用",
            ),
            icon_name="utilities-terminal-symbolic",
            live=False,
        )
        for name, cmd in (("Podman", "podman"), ("Distrobox", "distrobox"), ("Flatpak", "flatpak")):
            ok = bool(shutil.which(cmd))
            pack(pod_card, data_row(
                _safe_wrap_label(name, "control-label"),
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
        self._set_notice(
            tr("Checking Arch updates and Docker…", "正在检查软件包更新与 Docker 状态…")
            if check_updates
            else tr("Reading packages and containers…", "正在读取软件包与容器状态…")
        )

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

        self._populate_redundant_box(self.redundant_box, redundant)
        self._last_redundant_pkgs = redundant
        if hasattr(self, "suites_redundant_box") and widget_alive(self.suites_redundant_box):
            self._render_suites_redundant(redundant)

        pack(self.pkg_stats, data_row(
            _safe_wrap_label(tr("Installed packages", "已安装软件包"), "control-label"),
            status_badge(str(pkg.get("installed_count", 0)), "info"),
        ))
        orphans = list(pkg.get("orphans") or [])
        orphan_count = len(orphans)
        pack(self.pkg_stats, data_row(
            _safe_wrap_label(tr("Orphan packages", "孤立依赖包"), "control-label"),
            status_badge(str(orphan_count), "warn" if orphan_count else "ok"),
        ))
        cache_bytes = int(pkg.get("cache_bytes") or 0)
        cache_files = int(pkg.get("cache_files") or 0)
        cache_lbl = f"{format_bytes(cache_bytes)} ({cache_files})"
        pack(self.pkg_stats, data_row(
            _safe_wrap_label(tr("Pacman package cache", "Pacman 包缓存体积"), "control-label"),
            status_badge(cache_lbl, "warn" if cache_bytes > 1024**3 else "info"),
        ))

        if pkg.get("updates_checked"):
            used_fallback = bool(pkg.get("used_fallback_qu")) or (
                not shutil.which("checkupdates") and bool(pkg.get("pacman_available", True))
            )
            if used_fallback:
                pack(self.updates_box, data_row(
                    _safe_wrap_label(
                        tr(
                            "pacman-contrib (checkupdates) is missing; fallback pacman -Qu reads cached local sync databases and may miss recent updates.",
                            "未安装 pacman-contrib，已回退本地同步库检查，结果可能滞后，建议安装后重新检测。",
                        ),
                        "hint",
                    ),
                    status_badge(tr("Cached DB", "本地缓存"), "warn"),
                ))
            updates = list(pkg.get("updates") or [])
            aur_updates = list(pkg.get("aur_updates") or [])
            total = len(updates) + len(aur_updates)
            if total == 0:
                pack(self.updates_box, _safe_wrap_label(tr("System is up to date.", "所有软件包均为最新。"), "hint"))
            else:
                pack(self.updates_box, _safe_wrap_label(
                    tr(
                        f"{len(updates)} official + {len(aur_updates)} AUR updates available:",
                        f"发现 {len(updates)} 个官方源更新 + {len(aur_updates)} 个 AUR 更新：",
                    ),
                    "control-label",
                ))
                for line in (updates + aur_updates)[:14]:
                    pack(self.updates_box, _safe_wrap_label(f"• {line}", "hint"))
                if total > 14:
                    pack(self.updates_box, _safe_wrap_label(
                        tr(f"… and {total - 14} more", f"… 还有 {total - 14} 项"),
                        "hint",
                    ))
        elif orphans:
            pack(self.updates_box, _safe_wrap_label(
                tr("Orphans: ", "孤立包：") + ", ".join(str(x) for x in orphans[:8]),
                "hint",
            ))

        if not dk.get("installed"):
            pack(self.docker_box, _safe_wrap_label(
                tr(
                    "Docker is not installed. Use the dependency strip or Full Suite to install.",
                    "本机未安装 Docker，点击本卡片内的安装按钮即可一键安装。",
                ),
                "hint",
            ))
        elif not dk.get("running"):
            dk_err = dk.get("error") or ""
            pack(self.docker_box, _safe_wrap_label(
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
                pack(self.docker_box, _safe_wrap_label(
                    tr("Docker is running; no containers found.", "Docker 服务运行中，当前没有容器。"),
                    "hint",
                ))
            for c in containers:
                c_name = str(c.get("name") or "")
                c_state = str(c.get("state") or "unknown")
                col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=1)
                col._row_expand = True
                pack(col, _safe_wrap_label(c_name, "control-label"))
                sub = _DOT_SEP.join((str(c.get("image", "")), str(c.get("status", ""))))
                if c.get("ports"):
                    sub += f"\n{c['ports']}"
                pack(col, _safe_wrap_label(sub, "hint"))
                running = c_state == "running"
                acts = Gtk.Box(spacing=4)
                pack(acts, status_badge(c_state, "ok" if running else "warn"))
                tbtn = style(Gtk.Button(label=tr("Stop", "停止") if running else tr("Start", "启动")), "small-button")
                rbtn = style(Gtk.Button(label=tr("Restart", "重启")), "small-button")
                tbtn.connect(
                    "clicked",
                    lambda _b, n=c_name, a=("stop" if running else "start"), btns=(tbtn, rbtn): self._docker_op(n, a, btns),
                )
                rbtn.connect(
                    "clicked",
                    lambda _b, n=c_name, btns=(tbtn, rbtn): self._docker_op(n, "restart", btns),
                )
                pack(acts, tbtn)
                pack(acts, rbtn)
                pack(self.docker_box, data_row(col, acts))

        for container in (self.pkg_stats, self.updates_box, self.docker_box, self.redundant_box):
            container.show_all()

    def _ask_clean_cache(self):
        self._clear_confirm()
        bar, cancel = inline_confirm_bar(
            tr(
                "Clean old Pacman package cache (keeps latest versions, requires Polkit)?",
                "确认清理旧版 Pacman 包缓存？（保留最新两版缓存，需要管理员授权）",
            ),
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
            lambda _: (
                set_widgets_sensitive((self.clean_btn,), True),
                self.panel.feedback(tr("Package cache cleaned", "包缓存已清理")),
                self.refresh(),
            ),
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
            lambda _: (
                set_widgets_sensitive(buttons, True),
                self.panel.feedback(tr(f"Container {name}: {action}", f"容器 {name} 已完成 {action}")),
                self.refresh(),
            ),
            lambda err: (set_widgets_sensitive(buttons, True), self._set_notice(str(err))),
            commit=True,
        )
