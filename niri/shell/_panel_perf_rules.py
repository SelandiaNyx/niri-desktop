"""Per-application dynamic performance scheduling rules mixin for ``panel_performance``."""
from __future__ import annotations

import sys

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk

from _panel_runtime import clear_container, guarded, set_widgets_sensitive, widget_alive
from control_widgets import data_row, pack, status_badge, style, wrap_label
from i18n import tr
import performance_backend as _default_perf_backend
import system_tweaks_backend as _default_tweaks


def _owner_mod():
    return sys.modules.get("panel_performance")


def _perf_backend():
    mod = _owner_mod()
    return getattr(mod, "perf_backend", _default_perf_backend) if mod is not None else _default_perf_backend


def _tweaks():
    mod = _owner_mod()
    return getattr(mod, "tweaks", _default_tweaks) if mod is not None else _default_tweaks


def _icon_widget(icon_name: str, size: int = 22) -> Gtk.Image:
    mod = _owner_mod()
    fn = getattr(mod, "_app_icon_widget", None) if mod is not None else None
    if callable(fn):
        return fn(icon_name, size)
    img = Gtk.Image.new_from_icon_name(icon_name or "application-x-executable", Gtk.IconSize.LARGE_TOOLBAR)
    img.set_pixel_size(size)
    return img


class _PerfRulesMixin:
    """Mixin managing automatic per-app performance scheduling rules inside ``PerformancePage``."""

    def _perf_target_mode_choices(self, *, include_off: bool = True) -> list[tuple[str, str]]:
        items: list[tuple[str, str]] = []
        if include_off:
            items.append(("off", tr("Do not auto-switch", "不自动切换")))
        items.extend([
            ("performance", tr("Performance", "高性能")),
            ("gaming", tr("Gaming", "游戏模式")),
            ("balanced", tr("Balanced", "平衡模式")),
            ("eco", tr("Power Saver", "节能模式")),
        ])
        return items

    def _on_perf_rule_tab_toggled(self, btn: Gtk.ToggleButton, tab_key: str) -> None:
        if self._populating_perf_rules:
            return
        all_tabs = (
            ("rules", self.perf_tab_rules_btn),
            ("running", self.perf_tab_running_btn),
            ("installed", self.perf_tab_installed_btn),
        )
        if not btn.get_active():
            if not any(w.get_active() for _k, w in all_tabs):
                with guarded(self, "_populating_perf_rules"):
                    btn.set_active(True)
            return
        self._perf_rules_tab = tab_key
        self._perf_rules_show_all = False
        with guarded(self, "_populating_perf_rules"):
            for key, widget in all_tabs:
                if widget.get_active() != (key == tab_key):
                    widget.set_active(key == tab_key)
        self._rebuild_perf_rule_rows()

    def refresh_perf_rules(self) -> None:
        apps_snapshot = self._gpu_routing_data.get("apps")
        installed = list(apps_snapshot) if apps_snapshot else None
        token = self._rules_gate.next()
        pb = _perf_backend()

        def done(data: dict) -> None:
            if not self._rules_gate.is_current(token) or not widget_alive(self, self.panel):
                return
            self._render_perf_rules(data)

        self.panel.work(
            lambda: pb.list_selectable_apps(installed_apps=installed),
            done,
            lambda err: self.panel.feedback(str(err), True) if self._rules_gate.is_current(token) else None,
        )

    def _render_perf_rules(self, data: dict) -> None:
        self._perf_rules_data = data or {"rules": [], "running": [], "installed": [], "active_matches": []}
        rules = self._perf_rules_data.get("rules") or []
        running = self._perf_rules_data.get("running") or []
        self.perf_tab_rules_btn.set_label(tr(f"Selected ({len(rules)})", f"已选规则（{len(rules)}）"))
        self.perf_tab_running_btn.set_label(tr(f"Running ({len(running)})", f"当前运行（{len(running)}）"))
        self.perf_rules_clear_btn.set_sensitive(bool(rules) and not getattr(self, "_perf_rules_busy", False))
        self._rebuild_perf_rule_rows()

    def _build_perf_rule_row(self, item: dict, tab: str) -> Gtk.Widget:
        pb = _perf_backend()
        info_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
        info_box._row_expand = True
        label_text = str(item.get("label") or item.get("match") or "")
        pack(info_box, wrap_label(label_text, "control-label"))

        meta_parts: list[str] = []
        if item.get("match"):
            meta_parts.append(str(item["match"]))
        if item.get("title"):
            meta_parts.append(tr(f"title: {item['title']}", f"标题含：{item['title']}"))
        elif item.get("window_title") and tab == "running":
            wt = str(item["window_title"])[:48]
            if wt and wt.lower() != str(item.get("match") or "").lower():
                meta_parts.append(wt)
        if item.get("match_process"):
            meta_parts.append(tr("process match", "含后台进程"))
        pack(info_box, wrap_label(" · ".join(meta_parts) or "—", "hint"))

        row_children: list[Gtk.Widget] = [_icon_widget(str(item.get("icon") or "")), info_box]
        if item.get("is_running"):
            row_children.append(status_badge(tr("Running", "运行中"), "ok"))

        if tab == "rules":
            rule_id = str(item.get("id") or "")
            combo = Gtk.ComboBoxText()
            for mid, mlbl in self._perf_target_mode_choices(include_off=False):
                combo.append(mid, mlbl)
            combo.set_active_id(str(item.get("mode") or "balanced"))
            combo.set_valign(Gtk.Align.CENTER)
            combo.connect("changed", self._on_perf_rule_mode_changed, dict(item), False)
            row_children.append(combo)

            sw = Gtk.Switch()
            sw.set_valign(Gtk.Align.CENTER)
            sw.set_active(bool(item.get("enabled", True)))
            sw.set_tooltip_text(tr("Enable or pause this rule", "启用或暂停该规则"))
            sw.connect("state-set", self._on_perf_rule_toggled, rule_id)
            row_children.append(sw)

            rm_btn = style(Gtk.Button(label="×"), "flat")
            rm_btn.set_valign(Gtk.Align.CENTER)
            rm_btn.set_tooltip_text(tr("Remove rule", "移除规则"))
            rm_btn.connect("clicked", lambda b, rid=rule_id, lbl=label_text: self._remove_perf_rule(rid, lbl, b))
            row_children.append(rm_btn)
        else:
            active_mode = item.get("configured_mode") or "off"
            if active_mode != "off":
                row_children.append(status_badge(pb.mode_meta(active_mode)["short"], "info"))
            combo = Gtk.ComboBoxText()
            for mid, mlbl in self._perf_target_mode_choices(include_off=True):
                combo.append(mid, mlbl)
            combo.set_active_id(active_mode)
            combo.set_valign(Gtk.Align.CENTER)
            combo.connect("changed", self._on_perf_rule_mode_changed, dict(item), True)
            row_children.append(combo)

        return data_row(*row_children)

    def _rebuild_perf_rule_rows(self) -> None:
        with guarded(self, "_populating_perf_rules"):
            clear_container(self.perf_rule_rows)
            clear_container(self.perf_rule_footer)

            query = (self.perf_rule_search.get_text() or "").strip().casefold()
            tab = self._perf_rules_tab
            key = "rules" if tab == "rules" else ("running" if tab == "running" else "installed")
            items = list(self._perf_rules_data.get(key) or [])

            if query:
                filtered = [
                    item for item in items
                    if query in " ".join((
                        str(item.get("label") or ""),
                        str(item.get("name_en") or ""),
                        str(item.get("match") or ""),
                        str(item.get("title") or ""),
                        str(item.get("desktop_id") or ""),
                        " ".join(item.get("aliases") or ()),
                    )).casefold()
                ]
            else:
                filtered = items

            if not filtered:
                if tab == "rules" and not query:
                    msg = tr(
                        "No apps selected yet. Switch to “Running” or “Installed” above, or add a custom rule below — unselected apps will never trigger automatic mode changes.",
                        "尚未添加任何应用规则。可点击上方「当前运行」或「已安装软件」直接勾选，或在下方添加自定义规则；筛选器为空时不会触发自动切档。",
                    )
                elif tab == "running" and not query:
                    msg = tr("No open Niri windows detected.", "未检测到正在运行的 Niri 窗口。")
                else:
                    msg = tr("No matching applications or rules.", "未找到匹配的应用或规则。")
                pack(self.perf_rule_rows, wrap_label(msg, "hint"))
                self.perf_rule_rows.show_all()
                self.perf_rule_footer.show_all()
                return

            limit = len(filtered) if (self._perf_rules_show_all or query or tab != "installed") else 60
            visible = filtered[:limit]
            for item in visible:
                pack(self.perf_rule_rows, self._build_perf_rule_row(item, tab))

            if len(filtered) > len(visible):
                pack(self.perf_rule_footer, wrap_label(
                    tr("Showing first {shown} of {total} apps — use search to filter",
                       "当前显示前 {shown} / {total} 个应用，请输入关键词快速筛选").format(
                        shown=len(visible), total=len(filtered),
                    ),
                    "hint",
                ), True)
                show_all_btn = style(
                    Gtk.Button(label=tr("Show all ({total})", "显示全部（{total}）").format(total=len(filtered))),
                    "small-button",
                )

                def _expand(_btn):
                    self._perf_rules_show_all = True
                    self._rebuild_perf_rule_rows()

                show_all_btn.connect("clicked", _expand)
                pack(self.perf_rule_footer, show_all_btn)

            self.perf_rule_rows.show_all()
            self.perf_rule_footer.show_all()

    def _run_perf_rule_mutation(
        self,
        mutate_fn,
        *,
        after=None,
        widgets=(),
        rebuild_on_error: bool = False,
    ) -> None:
        pb = _perf_backend()
        tw = _tweaks()
        apps_snapshot = self._gpu_routing_data.get("apps")
        installed = list(apps_snapshot) if apps_snapshot else None
        token = self._rules_gate.next()
        hw_token = self._refresh_gate.next()
        set_widgets_sensitive(widgets, False)

        def op():
            mutate_fn(pb)
            tw.notify_bar_prefs_changed()
            return pb.read_state(detailed=True), pb.list_selectable_apps(installed_apps=installed)

        def done(res):
            set_widgets_sensitive(widgets, True)
            if not widget_alive(self, self.panel):
                return
            st, selectable = res
            if self._rules_gate.is_current(token):
                self._render_perf_rules(selectable)
            if self._refresh_gate.is_current(hw_token):
                self._render_hw(st)
            if callable(after):
                after(pb)

        def on_err(err):
            set_widgets_sensitive(widgets, True)
            if widget_alive(self, self.panel):
                if rebuild_on_error:
                    self._rebuild_perf_rule_rows()
                self.panel.feedback(str(err), True)

        self.panel.work(op, done, on_err, commit=True)

    def _on_perf_rule_mode_changed(self, combo: Gtk.ComboBoxText, item: dict, allow_off: bool) -> None:
        if self._populating_perf_rules:
            return
        chosen = combo.get_active_id() or ""
        if not chosen:
            return
        rule_id = str(item.get("rule_id") or item.get("id") or "")
        label = str(item.get("label") or item.get("match") or rule_id)
        if allow_off and chosen == "off":
            self._remove_perf_rule(rule_id, label, combo)
            return
        existing = next(
            (r for r in (self._perf_rules_data.get("rules") or ()) if str(r.get("id") or "") == rule_id),
            None,
        )
        base = existing if existing is not None else item
        payload = {
            "id": rule_id,
            "label": str(base.get("label") or label),
            "match": str(base.get("match") or item.get("match") or ""),
            "title": str(base.get("title") or item.get("title") or ""),
            "aliases": list(base.get("aliases") or item.get("aliases") or ()),
            "mode": chosen,
            "enabled": bool(existing.get("enabled", True)) if existing is not None else (
                bool(item.get("enabled", True)) if not allow_off else True
            ),
            "match_process": bool(base.get("match_process", False)),
            "icon": str(base.get("icon") or item.get("icon") or ""),
        }
        self._run_perf_rule_mutation(
            lambda pb: pb.upsert_app_rule(payload),
            after=lambda pb: self.panel.feedback(
                tr("Rule saved: {app} → {mode}", "已保存调度规则：{app} → {mode}").format(
                    app=label, mode=pb.mode_meta(chosen)["label"],
                )
            ),
            widgets=(combo,),
            rebuild_on_error=True,
        )

    def _on_perf_rule_toggled(self, switch: Gtk.Switch, state: bool, rule_id: str) -> bool:
        if self._populating_perf_rules:
            return False
        self._run_perf_rule_mutation(
            lambda pb: pb.toggle_app_rule(rule_id, bool(state)),
            widgets=(switch,),
            rebuild_on_error=True,
        )
        return False

    def _remove_perf_rule(self, rule_id: str, label: str, widget: Gtk.Widget | None = None) -> None:
        self._run_perf_rule_mutation(
            lambda pb: pb.remove_app_rule(rule_id),
            after=lambda _pb: self.panel.feedback(
                tr("Removed scheduling rule for {app}", "已移除 {app} 的自动调度规则").format(app=label)
            ),
            widgets=(widget,),
        )

    def _clear_all_perf_rules(self) -> None:
        if getattr(self, "_perf_rules_busy", False):
            return
        self._perf_rules_busy = True

        def _after(_pb):
            self._perf_rules_busy = False
            self.panel.feedback(tr("Cleared all app scheduling rules", "已清空全部应用调度规则"))

        pb = _perf_backend()
        tw = _tweaks()
        installed = self._gpu_routing_data.get("apps") or None
        token = self._rules_gate.next()
        hw_token = self._refresh_gate.next()
        self.perf_rules_clear_btn.set_sensitive(False)

        def op():
            pb.set_app_rules([])
            tw.notify_bar_prefs_changed()
            return pb.read_state(detailed=True), pb.list_selectable_apps(installed_apps=installed)

        def done(res):
            st, selectable = res
            self._perf_rules_busy = False
            if not widget_alive(self, self.panel):
                return
            if self._rules_gate.is_current(token):
                self._render_perf_rules(selectable)
            if self._refresh_gate.is_current(hw_token):
                self._render_hw(st)
            _after(pb)

        def on_err(err):
            self._perf_rules_busy = False
            if widget_alive(self, self.panel):
                self.perf_rules_clear_btn.set_sensitive(bool(self._perf_rules_data.get("rules")))
                self.panel.feedback(str(err), True)

        self.panel.work(op, done, on_err, commit=True)

    def _add_custom_perf_rule(self) -> None:
        match_txt = (self.perf_custom_match.get_text() or "").strip()
        title_txt = (self.perf_custom_title.get_text() or "").strip()
        mode_id = self.perf_custom_mode.get_active_id() or "performance"
        match_proc = bool(self.perf_custom_proc.get_active())
        if not match_txt and not title_txt:
            self.panel.feedback(
                tr("Enter an app_id/process name or window title keyword", "请输入 app_id/进程名或窗口标题关键词"),
                True,
            )
            return
        payload = {
            "match": match_txt,
            "title": title_txt,
            "mode": mode_id,
            "enabled": True,
            "match_process": match_proc,
        }
        add_btn = getattr(self, "_perf_custom_add_btn", None)

        def _after(pb):
            self.perf_custom_match.set_text("")
            self.perf_custom_title.set_text("")
            self.perf_custom_proc.set_active(False)
            self._perf_rules_tab = "rules"
            with guarded(self, "_populating_perf_rules"):
                self.perf_tab_rules_btn.set_active(True)
                self.perf_tab_running_btn.set_active(False)
                self.perf_tab_installed_btn.set_active(False)
            self._rebuild_perf_rule_rows()
            self.panel.feedback(
                tr("Added rule: {target} → {mode}", "已添加规则：{target} → {mode}").format(
                    target=title_txt or match_txt, mode=pb.mode_meta(mode_id)["label"],
                )
            )

        self._run_perf_rule_mutation(
            lambda pb: pb.upsert_app_rule(payload),
            after=_after,
            widgets=(add_btn,),
        )
