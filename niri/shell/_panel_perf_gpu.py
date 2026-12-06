"""Per-application GPU preference, Waydroid container GPU, and CLI snippets mixin for ``panel_performance``."""
from __future__ import annotations

import logging
from pathlib import Path
import shlex
import subprocess as _default_subprocess
import sys

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gio, GLib, Gtk

from _panel_runtime import clear_container, guarded, set_widgets_sensitive, widget_alive
from control_widgets import data_row, pack, status_badge, style, wrap_label
import gpu_routing_backend as _default_gpu_routing
from i18n import tr
from omni_ui import run_terminal_command

_LOG = logging.getLogger(__name__)


def _owner_mod():
    return sys.modules.get("panel_performance")


def _gpu_routing():
    mod = _owner_mod()
    return getattr(mod, "gpu_routing", _default_gpu_routing) if mod is not None else _default_gpu_routing


def _subprocess():
    mod = _owner_mod()
    return getattr(mod, "subprocess", _default_subprocess) if mod is not None else _default_subprocess


def _icon_widget(icon_name: str, size: int = 22) -> Gtk.Image:
    mod = _owner_mod()
    fn = getattr(mod, "_app_icon_widget", None) if mod is not None else None
    if callable(fn):
        return fn(icon_name, size)
    img = Gtk.Image.new_from_icon_name(icon_name or "application-x-executable", Gtk.IconSize.LARGE_TOOLBAR)
    img.set_pixel_size(size)
    return img


class _PerfGpuMixin:
    """Mixin implementing per-app GPU routing, Waydroid container GPU card, and file monitoring."""

    def refresh_gpu_routing(self) -> None:
        token = self._gpu_gate.next()
        routing_mod = _gpu_routing()

        def done(data: dict) -> None:
            if not self._gpu_gate.is_current(token) or not widget_alive(self, self.panel):
                return
            self._render_gpu_routing(data)

        self.panel.work(
            routing_mod.read_routing_summary,
            done,
            lambda err: self.panel.feedback(str(err), True) if self._gpu_gate.is_current(token) else None,
        )

    def _on_gpu_filter_toggled(self, btn: Gtk.ToggleButton, custom_only: bool) -> None:
        if self._populating_gpu_apps:
            return
        if not btn.get_active():
            other = self.gpu_filter_all_btn if custom_only else self.gpu_filter_custom_btn
            if not other.get_active():
                with guarded(self, "_populating_gpu_apps"):
                    btn.set_active(True)
            return
        self._gpu_filter_custom = custom_only
        with guarded(self, "_populating_gpu_apps"):
            (self.gpu_filter_all_btn if custom_only else self.gpu_filter_custom_btn).set_active(False)
        self._rebuild_gpu_app_rows()

    def _gpu_mode_choices(self, current_mode: str = "default") -> list[tuple[str, str]]:
        gpus = self._gpu_routing_data.get("gpus") or []
        choices: list[tuple[str, str]] = [
            ("default", tr("System default", "系统默认")),
        ]
        if self._gpu_routing_data.get("igpu") or not gpus:
            choices.append(("igpu", tr("Power saving (iGPU)", "节能核显（iGPU）")))
        if self._gpu_routing_data.get("dgpu") or not gpus:
            choices.append(("dgpu", tr("High performance (dGPU)", "高性能独显（dGPU）")))
        if len(gpus) > 2:
            for g in gpus:
                slot = g.get("pci_slot") or ""
                if slot:
                    choices.append((f"pci-{slot}", f"{g.get('name') or slot} ({slot})"))
        known_ids = {cid for cid, _ in choices}
        if current_mode and current_mode not in known_ids:
            choices.append((current_mode, current_mode))
        return choices

    def _gpu_mode_label(self, mode: str) -> str:
        for cid, lbl in self._gpu_mode_choices(mode):
            if cid == mode:
                return lbl
        return mode

    def _on_app_gpu_changed(self, combo: Gtk.ComboBoxText, desktop_id: str, app_name: str) -> None:
        if self._populating_gpu_apps:
            return
        mode = combo.get_active_id() or "default"
        mode_lbl = self._gpu_mode_label(mode)
        routing_mod = _gpu_routing()
        combo.set_sensitive(False)
        token = self._gpu_gate.next()

        def op() -> dict:
            ok, msg = routing_mod.set_app_gpu_preference(desktop_id, mode)
            if not ok:
                raise RuntimeError(msg)
            return routing_mod.read_routing_summary()

        def done(summary: dict) -> None:
            if not widget_alive(self, self.panel):
                return
            if self._gpu_gate.is_current(token):
                self._render_gpu_routing(summary)
            self.panel.feedback(
                tr("Saved {app} → {mode} (takes effect on next launch)",
                   "已设置 {app} → {mode}（重启该软件后生效）").format(app=app_name, mode=mode_lbl)
            )

        def on_err(err) -> None:
            if widget_alive(self, self.panel):
                self._rebuild_gpu_app_rows()
                self.panel.feedback(str(err), True)

        self.panel.work(op, done, on_err, commit=True)

    def _reset_all_gpu_prefs(self) -> None:
        if getattr(self, "_gpu_reset_busy", False):
            return
        self._gpu_reset_busy = True
        self.gpu_reset_all_btn.set_sensitive(False)
        routing_mod = _gpu_routing()
        token = self._gpu_gate.next()

        def op() -> tuple[int, dict]:
            _ok, count = routing_mod.reset_all_app_preferences()
            return count, routing_mod.read_routing_summary()

        def done(res) -> None:
            self._gpu_reset_busy = False
            if not widget_alive(self, self.panel):
                return
            count, summary = res
            if self._gpu_gate.is_current(token):
                self._render_gpu_routing(summary)
            self.panel.feedback(
                tr("Reset {count} application(s) to system default GPU",
                   "已将 {count} 个应用恢复为系统默认显卡").format(count=count)
            )

        def on_err(err) -> None:
            self._gpu_reset_busy = False
            if widget_alive(self, self.panel):
                custom_count = int(self._gpu_routing_data.get("custom_count") or 0)
                self.gpu_reset_all_btn.set_sensitive(custom_count > 0)
                self.panel.feedback(str(err), True)

        self.panel.work(op, done, on_err, commit=True)

    def _render_gpu_routing(self, data: dict) -> None:
        self._gpu_routing_data = data or {}
        gpus = self._gpu_routing_data.get("gpus") or []
        topo_rows: list[tuple[str, str, str]] = []
        for g in gpus:
            role_lbl = (
                tr("High performance (dGPU)", "高性能独显（dGPU）")
                if g.get("role") == "dgpu"
                else tr("Power saving (iGPU)", "节能核显（iGPU）")
            )
            details = [g.get("driver") or "drm"]
            if g.get("render_node"):
                details.append(str(g["render_node"]).rsplit("/", 1)[-1])
            if g.get("connected_outputs"):
                details.append(",".join(g["connected_outputs"]))
            else:
                details.append(tr("Headless", "无直连屏"))
            topo_rows.append((
                f"{role_lbl} · {g.get('name') or 'GPU'}",
                " · ".join(details),
                "ok" if g.get("is_primary_display") else "info",
            ))
        if not topo_rows:
            topo_rows.append((
                tr("PCI graphics adapters", "PCI 显卡设备"),
                tr("None detected", "未检测到"),
                "warn",
            ))
        extra_hint = (
            tr("Single PCI GPU detected — preferences remain ready if a second GPU is enabled.",
               "当前仅检测到一块 PCI 显卡；启用核显或第二块显卡后即可按应用分流。")
            if len(gpus) == 1 else ""
        )
        if self._fill_rows(self.gpu_topology_rows, tuple(topo_rows), extra_key=extra_hint) and extra_hint:
            pack(self.gpu_topology_rows, wrap_label(extra_hint, "hint"))
            self.gpu_topology_rows.show_all()

        custom_count = int(self._gpu_routing_data.get("custom_count") or 0)
        self.gpu_filter_custom_btn.set_label(
            tr("Custom ({n})", "已自定义（{n}）").format(n=custom_count)
            if custom_count
            else tr("Custom", "已自定义")
        )
        self.gpu_reset_all_btn.set_sensitive(custom_count > 0 and not getattr(self, "_gpu_reset_busy", False))

        self._rebuild_gpu_app_rows()
        self._render_waydroid_gpu(self._gpu_routing_data)
        self._render_gpu_cli_snippets(self._gpu_routing_data)

    def _cleanup_waydroid_monitors(self, *_args) -> None:
        if self._waydroid_monitor_timer is not None:
            GLib.source_remove(self._waydroid_monitor_timer)
            self._waydroid_monitor_timer = None
        for mon in self._waydroid_monitors:
            try:
                mon.cancel()
            except (GLib.Error, RuntimeError, TypeError) as exc:
                _LOG.debug("Failed cancelling Waydroid file monitor: %s", exc)
        self._waydroid_monitors.clear()

    def _ensure_waydroid_monitors(self, paths=None) -> None:
        if self._waydroid_monitors:
            return
        routing_mod = _gpu_routing()
        watch_paths = tuple(paths) if paths is not None else routing_mod.WAYDROID_WATCH_PATHS
        events = {
            Gio.FileMonitorEvent.CHANGED,
            Gio.FileMonitorEvent.CHANGES_DONE_HINT,
            Gio.FileMonitorEvent.CREATED,
            Gio.FileMonitorEvent.DELETED,
            Gio.FileMonitorEvent.ATTRIBUTE_CHANGED,
        }
        moved_in = getattr(Gio.FileMonitorEvent, "MOVED_IN", None)
        if moved_in is not None:
            events.add(moved_in)

        def _on_changed(_mon, _file, _other, event_type) -> None:
            if event_type not in events or self.in_destruction():
                return
            if self._waydroid_monitor_timer is not None:
                GLib.source_remove(self._waydroid_monitor_timer)
            self._waydroid_monitor_timer = GLib.timeout_add(300, self._on_waydroid_files_changed)

        for path in watch_paths:
            try:
                p = Path(path)
                if not p.parent.is_dir():
                    continue
                gfile = Gio.File.new_for_path(str(p))
                mon = gfile.monitor_file(Gio.FileMonitorFlags.NONE, None)
                mon.connect("changed", _on_changed)
                self._waydroid_monitors.append(mon)
            except (GLib.Error, OSError, RuntimeError) as exc:
                _LOG.debug("Skipping Waydroid monitor for %s: %s", path, exc)

    def _on_waydroid_files_changed(self) -> bool:
        self._waydroid_monitor_timer = None
        if not widget_alive(self, self.panel):
            return GLib.SOURCE_REMOVE
        self.refresh_gpu_routing()
        return GLib.SOURCE_REMOVE

    def _clean_single_waydroid_override(self, desktop_id: str, app_name: str, btn: Gtk.Widget | None = None) -> None:
        set_widgets_sensitive((btn,), False)
        routing_mod = _gpu_routing()
        token = self._gpu_gate.next()

        def op() -> dict:
            ok, msg = routing_mod.set_app_gpu_preference(desktop_id, "default")
            if not ok:
                raise RuntimeError(msg)
            return routing_mod.read_routing_summary()

        def done(summary: dict) -> None:
            if not widget_alive(self, self.panel):
                return
            if self._gpu_gate.is_current(token):
                self._render_gpu_routing(summary)
            self.panel.feedback(
                tr("Cleaned ineffective override for {app}", "已清理 {app} 的无效显卡覆写").format(app=app_name)
            )

        def on_err(err) -> None:
            set_widgets_sensitive((btn,), True)
            self.panel.feedback(str(err), True)

        self.panel.work(op, done, on_err, commit=True)

    def _clean_waydroid_overrides(self, btn: Gtk.Widget | None = None) -> None:
        set_widgets_sensitive((btn,), False)
        routing_mod = _gpu_routing()
        token = self._gpu_gate.next()

        def op() -> tuple[list, dict]:
            _ok, cleaned = routing_mod.cleanup_stale_waydroid_overrides()
            return cleaned, routing_mod.read_routing_summary()

        def done(res) -> None:
            if not widget_alive(self, self.panel):
                return
            cleaned, summary = res
            if self._gpu_gate.is_current(token):
                self._render_gpu_routing(summary)
            self.panel.feedback(
                tr("Cleaned {count} stale Waydroid override(s)", "已清理 {count} 项无效 Waydroid 覆写").format(
                    count=len(cleaned)
                )
            )

        def on_err(err) -> None:
            set_widgets_sensitive((btn,), True)
            self.panel.feedback(str(err), True)

        self.panel.work(op, done, on_err, commit=True)

    def _launch_waydroid_gpu_switch(self, target_gpu: dict) -> None:
        if getattr(self, "_waydroid_switch_busy", False):
            return
        self._waydroid_switch_busy = True
        set_widgets_sensitive((self._waydroid_igpu_btn, self._waydroid_dgpu_btn), False)
        routing_mod = _gpu_routing()
        sp_mod = _subprocess()
        cmd = routing_mod.build_waydroid_gpu_switch_command(target_gpu)
        term_argv = run_terminal_command(
            ["bash", "-lc", cmd],
            title=tr("Waydroid GPU Switch", "切换 Waydroid 显卡"),
        )
        self.panel.feedback(tr("Opened terminal to switch Waydroid GPU…", "已打开终端执行 Waydroid 显卡切换…"))
        token = self._gpu_gate.next()

        def op() -> tuple[int, dict]:
            proc = sp_mod.Popen(
                term_argv,
                start_new_session=True,
                stdin=sp_mod.DEVNULL,
                stdout=sp_mod.DEVNULL,
                stderr=sp_mod.DEVNULL,
            )
            rc = proc.wait()
            return rc, routing_mod.read_routing_summary()

        def done(res) -> None:
            self._waydroid_switch_busy = False
            if not widget_alive(self, self.panel):
                return
            rc, summary = res
            if self._gpu_gate.is_current(token):
                self._render_gpu_routing(summary)
            wd = summary.get("waydroid") or {}
            target_node = target_gpu.get("render_node") or ""
            actual_node = wd.get("drm_device") or ""
            mismatch = bool(wd.get("config_mismatch"))
            if target_node and actual_node == target_node and not mismatch:
                self.panel.feedback(
                    tr("Waydroid GPU switched to {gpu} ({node})", "Waydroid 容器显卡已切换至 {gpu}（{node}）").format(
                        gpu=target_gpu.get("name") or target_gpu.get("pci_slot", ""),
                        node=actual_node.rsplit("/", 1)[-1],
                    )
                )
            elif rc != 0:
                self.panel.feedback(
                    tr("Waydroid GPU switch did not complete (exit {code})", "Waydroid 显卡切换未完成（退出码 {code}）").format(
                        code=rc
                    ),
                    True,
                )
            else:
                self.panel.feedback(
                    tr("Waydroid GPU remains {node} — check terminal output", "Waydroid 容器显卡仍为 {node}，请查看终端输出").format(
                        node=(actual_node or "—").rsplit("/", 1)[-1]
                    ),
                    True,
                )

        def on_err(err) -> None:
            self._waydroid_switch_busy = False
            if widget_alive(self, self.panel):
                self._render_waydroid_gpu(self._gpu_routing_data)
                self.panel.feedback(str(err), True)

        self.panel.work(op, done, on_err, commit=True)

    def _is_waydroid_app(self, app: dict) -> bool:
        if app.get("is_waydroid"):
            return True
        return bool(_gpu_routing().is_waydroid_desktop_entry(
            app.get("desktop_id", ""),
            app.get("orig_exec", ""),
            app.get("categories") or (),
        ))

    def _filter_gpu_apps(self, query: str) -> list[tuple[dict, bool]]:
        apps = list(self._gpu_routing_data.get("apps") or [])
        filtered: list[tuple[dict, bool]] = []
        for app in apps:
            is_wd = self._is_waydroid_app(app)
            desktop_id = str(app.get("desktop_id") or "")
            gpu_mode = str(app.get("gpu_mode") or "default")
            is_wd_subapp = is_wd and desktop_id.lower() != "waydroid.desktop"
            if self._gpu_filter_custom and gpu_mode == "default":
                continue
            if not query and not self._gpu_filter_custom and is_wd_subapp and gpu_mode == "default":
                continue
            if query:
                haystack = " ".join((
                    str(app.get("name") or ""),
                    str(app.get("name_en") or ""),
                    desktop_id,
                    str(app.get("orig_exec") or ""),
                    " ".join(app.get("categories") or ()),
                )).casefold()
                if query not in haystack:
                    continue
            filtered.append((app, is_wd))
        return filtered

    def _build_gpu_app_row(self, app: dict, is_wd: bool) -> Gtk.Widget:
        name = str(app.get("name") or app.get("desktop_id") or "")
        desktop_id = str(app.get("desktop_id") or "")
        gpu_mode = str(app.get("gpu_mode") or "default")

        info_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
        info_box._row_expand = True
        pack(info_box, wrap_label(name, "control-label"))
        row_children: list[Gtk.Widget] = [_icon_widget(str(app.get("icon") or "")), info_box]

        if is_wd:
            if gpu_mode != "default":
                sub_txt = (
                    f"{desktop_id} · "
                    f"{tr('Ineffective per-app wrapper (uses container GPU)', '无效按应用覆写（实际跟随容器显卡）')}"
                )
                pack(info_box, wrap_label(sub_txt, "hint"))
                row_children.append(status_badge(tr("Stale override", "无效覆写"), "warn"))
                clean_btn = style(Gtk.Button(label=tr("Clean override", "清理无效覆写")), "small-button")
                clean_btn.set_valign(Gtk.Align.CENTER)
                clean_btn.connect(
                    "clicked",
                    lambda b, did=desktop_id, nm=name: self._clean_single_waydroid_override(did, nm, b),
                )
                row_children.append(clean_btn)
            else:
                sub_txt = (
                    f"{desktop_id} · "
                    f"{tr('Managed by Waydroid Container GPU below', '由下方 Waydroid 容器显卡统一管理')}"
                )
                pack(info_box, wrap_label(sub_txt, "hint"))
                row_children.append(status_badge(tr("Container GPU", "容器显卡管理"), "info"))
            return data_row(*row_children)

        sub_txt = desktop_id if gpu_mode == "default" else f"{desktop_id} · {tr('Modified', '已指定')}"
        pack(info_box, wrap_label(sub_txt, "hint"))

        combo = Gtk.ComboBoxText()
        for cid, lbl in self._gpu_mode_choices(gpu_mode):
            combo.append(cid, lbl)
        combo.set_active_id(gpu_mode)
        combo.set_valign(Gtk.Align.CENTER)
        combo.connect("changed", self._on_app_gpu_changed, desktop_id, name)

        if gpu_mode == "igpu":
            row_children.append(status_badge("iGPU", "info"))
        elif gpu_mode == "dgpu":
            row_children.append(status_badge("dGPU", "ok"))
        elif gpu_mode != "default":
            row_children.append(status_badge(gpu_mode, "info"))
        row_children.append(combo)
        return data_row(*row_children)

    def _rebuild_gpu_app_rows(self) -> None:
        with guarded(self, "_populating_gpu_apps"):
            clear_container(self.gpu_app_rows)
            clear_container(self.gpu_list_footer)

            query = (self.gpu_app_search.get_text() or "").strip().casefold()
            filtered = self._filter_gpu_apps(query)
            if not filtered:
                msg = (
                    tr("No apps have a custom GPU preference yet.", "尚未为任何应用设置自定义显卡。")
                    if self._gpu_filter_custom and not query
                    else tr("No matching desktop applications.", "未找到匹配的桌面应用。")
                )
                pack(self.gpu_app_rows, wrap_label(msg, "hint"))
                self.gpu_app_rows.show_all()
                self.gpu_list_footer.show_all()
                return

            limit = len(filtered) if (self._gpu_show_all_apps or query or self._gpu_filter_custom) else 60
            visible = filtered[:limit]
            for app, is_wd in visible:
                pack(self.gpu_app_rows, self._build_gpu_app_row(app, is_wd))

            if len(filtered) > len(visible):
                pack(self.gpu_list_footer, wrap_label(
                    tr("Showing first {shown} of {total} apps — use search to filter",
                       "当前显示前 {shown} / {total} 个应用，请输入关键词快速筛选").format(
                        shown=len(visible), total=len(filtered)
                    ),
                    "hint",
                ), True)
                show_all_btn = style(
                    Gtk.Button(label=tr("Show all ({total})", "显示全部（{total}）").format(total=len(filtered))),
                    "small-button",
                )

                def _expand(_btn):
                    self._gpu_show_all_apps = True
                    self._rebuild_gpu_app_rows()

                show_all_btn.connect("clicked", _expand)
                pack(self.gpu_list_footer, show_all_btn)

            self.gpu_app_rows.show_all()
            self.gpu_list_footer.show_all()

    @staticmethod
    def _pick_waydroid_copy_target(igpu, dgpu, matched, igpu_synced: bool, dgpu_synced: bool, mismatch: bool):
        if igpu_synced and dgpu and dgpu.get("render_node"):
            return dgpu, tr("Copy dGPU command", "复制切独显命令")
        if dgpu_synced and igpu and igpu.get("render_node"):
            return igpu, tr("Copy iGPU command", "复制切核显命令")
        if mismatch and matched and matched.get("render_node"):
            return matched, tr("Copy sync command", "复制同步命令")
        if igpu and igpu.get("render_node"):
            return igpu, tr("Copy iGPU command", "复制切核显命令")
        if dgpu and dgpu.get("render_node"):
            return dgpu, tr("Copy dGPU command", "复制切独显命令")
        return None, tr("Copy command", "复制命令")

    def _build_waydroid_action_buttons(self, data: dict, matched, mismatch: bool) -> Gtk.Box:
        routing_mod = _gpu_routing()
        igpu = data.get("igpu")
        dgpu = data.get("dgpu")
        active_role = matched.get("role", "") if matched else ""
        igpu_synced = (active_role == "igpu") and not mismatch
        dgpu_synced = (active_role == "dgpu") and not mismatch
        busy = bool(getattr(self, "_waydroid_switch_busy", False))

        btn_row = Gtk.Box(spacing=8)
        if igpu and igpu.get("render_node"):
            lbl = tr("Using iGPU", "当前使用核显") if igpu_synced else tr("Switch to iGPU", "切换至核显")
            igpu_btn = style(Gtk.Button(label=lbl), "small-button" if igpu_synced else "accent-button")
            if not igpu_synced:
                igpu_btn.get_style_context().add_class("small-button")
            igpu_btn.set_sensitive(not igpu_synced and not busy)
            igpu_btn.connect("clicked", lambda _b, g=igpu: self._launch_waydroid_gpu_switch(g))
            pack(btn_row, igpu_btn)
            self._waydroid_igpu_btn = igpu_btn

        if dgpu and dgpu.get("render_node"):
            lbl = tr("Using dGPU", "当前使用独显") if dgpu_synced else tr("Switch to dGPU", "切换至独显")
            dgpu_btn = style(Gtk.Button(label=lbl), "small-button" if dgpu_synced else "accent-button")
            if not dgpu_synced:
                dgpu_btn.get_style_context().add_class("small-button")
            dgpu_btn.set_sensitive(not dgpu_synced and not busy)
            dgpu_btn.connect("clicked", lambda _b, g=dgpu: self._launch_waydroid_gpu_switch(g))
            pack(btn_row, dgpu_btn)
            self._waydroid_dgpu_btn = dgpu_btn

        copy_target, copy_lbl = self._pick_waydroid_copy_target(igpu, dgpu, matched, igpu_synced, dgpu_synced, mismatch)
        if copy_target is not None:
            copy_cmd = routing_mod.build_waydroid_gpu_switch_command(copy_target)
            copy_btn = style(Gtk.Button(label=copy_lbl), "small-button")
            copy_btn.connect(
                "clicked",
                lambda _b, c=copy_cmd: self._copy_text(c, tr("Waydroid GPU switch command", "Waydroid 显卡切换命令")),
            )
            pack(btn_row, copy_btn)
            self._waydroid_copy_btn = copy_btn

        verify_btn = style(Gtk.Button(label=tr("Copy verify command", "复制验证命令")), "small-button")
        verify_btn.connect(
            "clicked",
            lambda _b: self._copy_text(
                routing_mod.WAYDROID_VERIFY_COMMAND,
                tr("Waydroid GPU verify command", "Waydroid 显卡验证命令"),
            ),
        )
        pack(btn_row, verify_btn)
        self._waydroid_verify_btn = verify_btn
        return btn_row

    def _render_waydroid_gpu(self, data: dict) -> None:
        clear_container(self.waydroid_gpu_box)
        self._waydroid_igpu_btn = None
        self._waydroid_dgpu_btn = None
        self._waydroid_copy_btn = None
        self._waydroid_verify_btn = None
        wd = data.get("waydroid") or {}
        if not wd.get("installed"):
            self.waydroid_gpu_box.set_visible(False)
            return

        routing_mod = _gpu_routing()
        self._ensure_waydroid_monitors()
        self.waydroid_gpu_box.set_visible(True)
        row_box = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6), "dep-row")
        head = Gtk.Box(spacing=8)
        pack(head, wrap_label(tr("Waydroid Android Container GPU", "Waydroid 安卓容器显卡"), "control-label"), True)

        matched = wd.get("gpu")
        node_short = (wd.get("drm_device") or "").rsplit("/", 1)[-1]
        mismatch = bool(wd.get("config_mismatch"))
        if matched:
            role = str(matched.get("role") or "")
            badge_txt = f"{node_short} · {role.upper()} · {matched.get('name') or 'GPU'}"
            badge_kind = "warn" if mismatch else ("ok" if role == "dgpu" else "info")
        elif node_short:
            badge_txt = node_short
            badge_kind = "warn" if mismatch else "info"
        else:
            badge_txt = tr("Unconfigured", "未配置")
            badge_kind = "warn"
        pack(head, status_badge(badge_txt, badge_kind))
        if mismatch:
            pack(head, status_badge(tr("Config mismatch", "配置不一致"), "warn"))
        pack(row_box, head)

        if mismatch:
            pack(row_box, wrap_label(
                tr(
                    "Waydroid config files or pin hook disagree — click a GPU button below to re-sync all files.",
                    "检测到 Waydroid 配置文件或启动挂钩不一致，请点击下方显卡按钮统一同步。",
                ),
                "hint",
            ))

        stale = list(data.get("stale_waydroid_overrides") or [
            a.get("desktop_id", "")
            for a in (data.get("apps") or [])
            if self._is_waydroid_app(a) and a.get("gpu_mode", "default") != "default"
        ])
        if stale:
            stale_row = Gtk.Box(spacing=8)
            pack(stale_row, status_badge(tr("Stale override", "无效覆写"), "warn"))
            pack(stale_row, wrap_label(
                tr(
                    "Ineffective per-app gpu-run override found on Waydroid desktop entry.",
                    "检测到 Waydroid 桌面入口存在无效的按应用显卡覆写（对容器无效）。",
                ),
                "hint",
            ), True)
            clean_all_btn = style(Gtk.Button(label=tr("Clean override", "清理无效覆写")), "small-button")
            clean_all_btn.connect("clicked", lambda b: self._clean_waydroid_overrides(b))
            pack(stale_row, clean_all_btn)
            pack(row_box, stale_row)

        pack(row_box, wrap_label(
            tr(
                "Waydroid runs in an LXC container using config_nodes / waydroid_base.prop / waydroid.cfg. "
                "Verify active device with `{dev_cmd}` and GLES/Vulkan renderer with `{gl_cmd}` "
                "(Niri still composites windows on its own render-drm-device; Intel i915 gt_act_freq_mhz may read 0 between frames due to RC6 power-saving).",
                "Waydroid 运行在 LXC 容器中，由容器配置统一绑定渲染节点。验证容器设备请运行「{dev_cmd}」，验证 GLES/Vulkan 渲染器请运行「{gl_cmd}」"
                "（Niri 合成器仍使用自身配置的渲染节点合成画面；i915 核显在帧间隔进入 RC6 节能时 gt_act_freq_mhz 瞬时采样可能为 0，属正常现象）。",
            ).format(
                dev_cmd=routing_mod.WAYDROID_VERIFY_DEVICE_CMD,
                gl_cmd=routing_mod.WAYDROID_VERIFY_RENDERER_CMD,
            ),
            "hint",
        ))
        pack(row_box, self._build_waydroid_action_buttons(data, matched, mismatch))
        pack(self.waydroid_gpu_box, row_box)
        self.waydroid_gpu_box.show_all()

    def _render_gpu_cli_snippets(self, data: dict) -> None:
        runner = data.get("gpu_run_path") or "~/.config/niri/scripts/gpu-run"
        if getattr(self.gpu_cli_box, "_last_runner", None) == runner:
            return
        self.gpu_cli_box._last_runner = runner
        clear_container(self.gpu_cli_box)
        home_str = str(Path.home())
        display_runner = runner
        if runner.startswith(home_str + "/"):
            candidate = "~" + runner[len(home_str):]
            display_runner = candidate if not any(ch in candidate for ch in " \t'\"$&;|()") else shlex.quote(runner)
        elif any(ch in runner for ch in " \t'\"$&;|()"):
            display_runner = shlex.quote(runner)

        pack(self.gpu_cli_box, wrap_label(
            tr("Steam / CLI launch prefixes (for games launched inside Steam or Lutris)",
               "Steam 与命令行启动前缀（适用于在 Steam 或 Lutris 内启动的游戏）"),
            "control-label",
        ))
        snippets = (
            (tr("Force Power Saving (iGPU)", "强制走节能核显（iGPU）"), f"{display_runner} igpu -- %command%"),
            (tr("Force High Performance (dGPU)", "强制走高性能独显（dGPU）"), f"{display_runner} dgpu -- %command%"),
        )
        for title_txt, cmd_txt in snippets:
            row_card = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=3), "dep-row")
            head = Gtk.Box(spacing=6)
            pack(head, wrap_label(title_txt, "control-label"), True)
            copy_btn = style(Gtk.Button(label=tr("Copy", "复制")), "small-button")
            copy_btn.connect("clicked", lambda _b, c=cmd_txt: self._copy_text(c, c))
            pack(head, copy_btn)
            pack(row_card, head)
            cmd_lbl = pack(row_card, wrap_label(cmd_txt, "dep-pkg-name"))
            cmd_lbl.set_selectable(True)
            pack(self.gpu_cli_box, row_card)
        self.gpu_cli_box.show_all()
