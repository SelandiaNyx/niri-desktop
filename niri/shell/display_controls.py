"""Display settings page: Niri monitor arrangement, resolution/scale/VRR, night light, and DDC/CI contrast."""
from __future__ import annotations

import math
import re
import time

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk, Pango

from _panel_runtime import AsyncGate, guarded, set_widgets_sensitive, widget_alive
from control_widgets import card_grid, grid_add, pack, setting_row, style, wrap_label
import display_backend as backend
from display_canvas import DisplayArrangeCanvas
from i18n import tr
import night_light
from omni_ui import bento_card, omni_slider


class DisplaySettings(Gtk.Box):
    def __init__(self, panel):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self.panel = panel
        self.state = {"outputs": [], "saved": {}}
        self.loading = False
        self.busy = False
        self.frozen = {}
        self.token = None
        self.timer = None
        self._focus_source: int | None = None
        self._panel_destroy_hid: int | None = None
        self.guard = False
        self._nl_guard = False
        self._nl_busy = False
        self._nl_gate = AsyncGate()
        self._dragged_positions: dict[str, tuple[int, int]] = {}

        # Missing packages are auto-detected inline inside each feature card.

        self.notice = self.add_to(self, wrap_label(tr("Reading Niri outputs…", "正在读取屏幕…"), "hint"))
        self.keep_box = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8), "inline-confirm")
        self.keep_label = self.add_to(self.keep_box, wrap_label("", "control-label"))
        row = self.add_to(self.keep_box, Gtk.Box(spacing=8))
        self.keep_btn = self.add_to(row, self.button(tr("Keep settings", "保留设置"), self.keep), True)
        self.revert_btn = self.add_to(row, self.button(tr("Revert now (Esc)", "立即恢复原设置"), self.revert), True)
        self.add_to(self, self.keep_box)
        self.keep_box.set_no_show_all(True)

        self.form = self.add_to(self, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12))

        # Top card: Interactive multi-monitor arrangement canvas + output selector
        arr_card = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8), "card")
        pack(arr_card, wrap_label(tr("MONITOR ARRANGEMENT", "显示器布局与选择"), "section-title"))
        self.canvas = DisplayArrangeCanvas(on_select=self._canvas_select, on_move=self._canvas_move)
        pack(arr_card, self.canvas)
        sel_row = pack(arr_card, Gtk.Box(spacing=10))
        self.output = pack(sel_row, self.combo(), True)
        self.output.connect("changed", self.output_changed)
        self.current = pack(sel_row, wrap_label("", "hint"))
        pack(self.form, arr_card)

        wide = getattr(panel, "panel_width", 1200) >= 1020
        grid = pack(self.form, card_grid(wide, 12))

        # Left card: Mode, Scale presets, VRR & Position
        mode_card = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10), "card")
        pack(mode_card, wrap_label(tr("MODE, SCALE & LAYOUT", "分辨率、缩放与位置"), "section-title"))
        pack(mode_card, self.text(tr("Resolution @ Hz", "分辨率与刷新率")))
        self.mode = Gtk.ComboBoxText.new_with_entry()
        self.mode.get_child().set_placeholder_text("3840x2160@160")
        pack(mode_card, self.mode)

        scale_presets = pack(mode_card, Gtk.Box(spacing=4))
        for pct in (100, 125, 150, 175, 200):
            pbtn = style(Gtk.Button(label=f"{pct}%"), "small-button")
            pbtn.connect("clicked", lambda _b, v=pct: self.scale.set_value(v))
            pack(scale_presets, pbtn, True)
        self.scale = self.spin(mode_card, tr("Scale (%)", "缩放比例 (%)"), 50, 400, 5, 100)

        pack(mode_card, self.text(tr("Maximum bit depth", "位深上限")))
        self.depth = pack(mode_card, self.combo())
        for key, title in [("auto", tr("Automatic", "自动")), ("8", "8 bit"), ("10", "10 bit"), ("12", "12 bit"), ("16", "16 bit")]:
            self.depth.append(key, title)
        self.depth_note = pack(mode_card, wrap_label("", "hint"))

        pack(mode_card, self.text(tr("Rotation & mirror", "旋转与镜像")))
        self.rotation = pack(mode_card, self.combo())
        for key, title in [("normal", tr("Normal", "正常")), ("90", "90°"), ("180", "180°"), ("270", "270°"),
                           ("flipped", tr("Mirror", "镜像")), ("flipped-90", tr("Mirror 90°", "镜像 90°")),
                           ("flipped-180", tr("Mirror 180°", "镜像 180°")), ("flipped-270", tr("Mirror 270°", "镜像 270°"))]:
            self.rotation.append(key, title)
        self.rotation.connect("changed", self._rotation_changed)
        pos_row = pack(mode_card, Gtk.Box(spacing=10))
        self.x = self.spin(pos_row, "X", -32768, 32768, 1, 0)
        self.y = self.spin(pos_row, "Y", -32768, 32768, 1, 0)
        self.x.connect("value-changed", self._pos_spin_changed)
        self.y.connect("value-changed", self._pos_spin_changed)
        self.vrr = Gtk.CheckButton(label=tr("Variable refresh rate (VRR)", "可变刷新率（VRR）"))
        pack(mode_card, self.vrr)
        grid_add(grid, mode_card)

        # Right card: Night Light (Kelvin color temperature via wlsunset)
        nl_card = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10), "card")
        pack(nl_card, wrap_label(tr("NIGHT LIGHT (COLOR TEMPERATURE)", "夜间色温（Wayland 伽马）"), "section-title"))
        self.nl_switch = Gtk.Switch()
        self.nl_switch.connect("state-set", self._on_nl_change)
        pack(nl_card, setting_row(tr("Enable night light", "启用屏幕暖色温"), self.nl_switch,
                                  tr("Adjusts display color temperature across all windows via wlsunset", "通过 wlsunset 调节全屏显示色温以减少蓝光")))

        krow = pack(nl_card, Gtk.Box(spacing=8))
        pack(krow, wrap_label(tr("Color temperature", "色温"), "control-label"), True)
        self.nl_kelvin_label = pack(krow, wrap_label("4200K", "value"))
        self.nl_scale = Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, 2700, 6500, 100)
        self.nl_scale.set_draw_value(False)
        self.nl_scale.connect("value-changed", self._on_nl_scale)
        pack(nl_card, self.nl_scale)

        self.nl_schedule = Gtk.CheckButton(label=tr("Automatic sunset-to-sunrise schedule", "按日落至日出自动启停"))
        pack(nl_card, self.nl_schedule)
        self.nl_status = pack(nl_card, wrap_label("", "hint"))
        nl_btns = pack(nl_card, Gtk.Box(spacing=8))
        self.nl_apply_btn = style(Gtk.Button(label=tr("Apply night light", "应用色温设置")), "small-button")
        self.nl_apply_btn.connect("clicked", lambda _: self._save_night_light())
        nl_theme = style(Gtk.Button(label=tr("Theme eye-care mode…", "主题护眼档位…")), "small-button")
        nl_theme.connect("clicked", lambda _: self.panel.select_control_tab("appearance"))
        pack(nl_btns, self.nl_apply_btn, True)
        pack(nl_btns, nl_theme, True)
        right_stack = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        pack(right_stack, nl_card)

        ddc_card = bento_card(tr("DDC/CI MONITOR HARDWARE", "外接显示器 DDC/CI 控制"),
                              tr("Adjusts external monitor hardware contrast over I2C/DDC (VCP 0x12) via ddcutil",
                                 "通过 ddcutil 与 I2C/DDC 总线调节外接显示器硬件对比度（VCP-0x12）"),
                              icon_name="preferences-color-symbolic", live=True, requires=("ddcutil",))
        pack(ddc_card, omni_slider(self.panel, "displays.ddc_contrast", tr("DDC/CI hardware contrast", "DDC/CI 硬件对比度"), 0, 100, 5, unit="%")[0])
        pack(right_stack, ddc_card)
        grid_add(grid, right_stack)

        actions = pack(self, Gtk.Box(spacing=8))
        self.apply_button = pack(actions, self.button(tr("Test & apply display (15s safety)", "测试并应用显示设置（15 秒确认）"), self.apply), True)
        self.apply_button.get_style_context().add_class("accent-button")
        self.refresh_button = pack(actions, self.button(tr("Refresh outputs", "刷新屏幕"), self.refresh))

        self._panel_destroy_hid = self.panel.connect("destroy", self.closed)
        self.connect("destroy", self._on_self_destroy)
        self.form.set_sensitive(False)
        self.apply_button.set_sensitive(False)
        self._load_night_light()
        self.refresh()

    def _on_self_destroy(self, *_):
        self.closed()
        hid = self._panel_destroy_hid
        self._panel_destroy_hid = None
        if hid is not None:
            is_conn = getattr(self.panel, "handler_is_connected", None)
            if callable(is_conn) and is_conn(hid):
                self.panel.disconnect(hid)

    def _sync_nl_switch(self, active: bool) -> None:
        val = bool(active)
        with guarded(self, "_nl_guard"):
            self.nl_switch.set_active(val)
            self.nl_switch.set_state(val)

    def _sync_overview_nightlight_tile(self, enabled: bool, kelvin: int) -> None:
        aux_tiles = getattr(self.panel, "aux_tiles", None)
        if not isinstance(aux_tiles, dict):
            return
        tile_ref = aux_tiles.get("nightlight")
        if not tile_ref or len(tile_ref) < 3:
            return
        btn, lbl, group = tile_ref[0], tile_ref[1], tile_ref[2]
        if not widget_alive(btn, self.panel):
            return
        label_txt = f"{kelvin}K" if enabled else tr("Off", "已关闭")
        sync_fn = getattr(self.panel, "_sync_quick_aux_tile", None)
        if callable(sync_fn):
            sync_fn(tile_ref, enabled, label_txt)
            return
        with guarded(self.panel, "updating_tiles"):
            btn.set_active(bool(enabled))
        lbl.set_text(label_txt)
        ctx = group.get_style_context()
        (ctx.add_class if enabled else ctx.remove_class)("active")

    def _load_night_light(self):
        cfg = night_light.load_settings() or {}
        enabled = bool(cfg.get("enabled", False))
        kelvin = int(cfg.get("kelvin", 4200))
        schedule = bool(cfg.get("schedule", False))
        start_hour = int(cfg.get("start_hour", night_light.DEFAULTS["start_hour"]))
        end_hour = int(cfg.get("end_hour", night_light.DEFAULTS["end_hour"]))
        with guarded(self, "_nl_guard"):
            self.nl_switch.set_active(enabled)
            self.nl_switch.set_state(enabled)
            self.nl_scale.set_value(kelvin)
            self.nl_kelvin_label.set_text(f"{kelvin}K")
            self.nl_schedule.set_active(schedule)
        b = night_light.detect_backend()
        if b:
            if enabled and schedule and b == "wlsunset":
                self.nl_status.set_text(tr(
                    f"Scheduled via {b} ({kelvin}K, {start_hour:02d}:00–{end_hour:02d}:00)",
                    f"已通过 {b} 定时生效（{kelvin}K，{start_hour:02d}:00–{end_hour:02d}:00）",
                ))
            elif enabled and not schedule and b == "wlsunset" and kelvin >= 6500:
                self.nl_status.set_text(tr(
                    "Neutral daylight active (6500K, gamma override cleared)",
                    "已恢复中性日光色温（6500K，已停止硬件色温偏移）",
                ))
            elif enabled:
                self.nl_status.set_text(tr(f"Active via {b} ({kelvin}K)", f"已通过 {b} 生效（{kelvin}K）"))
            else:
                self.nl_status.set_text(tr(f"Wayland gamma backend ready: {b}", f"Wayland 伽马色温后端已就绪：{b}"))
        else:
            cmd = "sudo pacman -Syu --needed wlsunset"
            self.nl_status.set_text(
                tr(f"Install wlsunset ({cmd}) to enable display Kelvin gamma; theme-level warmth is available in Appearance.",
                   f"安装 wlsunset（{cmd}）即可启用屏幕硬件色温调节；主题级护眼暖色可在「外观」页配置。")
            )

    def _on_nl_scale(self, scale):
        self.nl_kelvin_label.set_text(f"{int(round(scale.get_value()))}K")

    def _on_nl_change(self, _sw, state):
        if self._nl_guard:
            return False
        target = bool(state)
        prev = bool(self.nl_switch.get_state())
        with guarded(self, "_nl_guard"):
            self.nl_switch.set_state(target)
        self._save_night_light(enabled_override=target, prev_enabled=prev)
        return True

    def _save_night_light(self, enabled_override=None, *, prev_enabled: bool | None = None):
        target_enabled = bool(self.nl_switch.get_active()) if enabled_override is None else bool(enabled_override)
        rollback_to = bool(self.nl_switch.get_state()) if prev_enabled is None else bool(prev_enabled)
        kelvin = int(round(self.nl_scale.get_value()))
        schedule = bool(self.nl_schedule.get_active())
        widgets = (self.nl_apply_btn, self.nl_switch)
        token = self._nl_gate.next()
        self._nl_busy = True
        set_widgets_sensitive(widgets, False)

        def op():
            prev_cfg = night_light.load_settings() or dict(night_light.DEFAULTS)
            data = {
                **prev_cfg,
                "enabled": target_enabled,
                "kelvin": kelvin,
                "schedule": schedule,
            }
            saved = night_light.save_settings(data)
            hw_active, msg = night_light.apply_gamma(saved)
            # apply_gamma() returns (hardware_active, message), NOT (success, message):
            # disabling night light succeeds with hw_active=False.
            succeeded = (not target_enabled) or bool(hw_active)
            if not succeeded:
                night_light.save_settings({**prev_cfg, "enabled": False})
                final_enabled = False
            else:
                final_enabled = bool(saved.get("enabled", target_enabled))
            return succeeded, final_enabled, int(saved.get("kelvin", kelvin)), str(msg)

        def done(res):
            if not self._nl_gate.is_current(token) or not widget_alive(self, self.panel):
                return
            self._nl_busy = False
            set_widgets_sensitive(widgets, True)
            if isinstance(res, tuple) and len(res) == 4:
                succeeded, final_enabled, final_kelvin, msg = res
            elif isinstance(res, tuple) and len(res) == 2:
                hw_active, msg = bool(res[0]), str(res[1])
                succeeded = (not target_enabled) or hw_active
                final_enabled = target_enabled if succeeded else False
                final_kelvin = kelvin
            else:
                succeeded, final_enabled, final_kelvin, msg = True, target_enabled, kelvin, str(res)
            self._sync_nl_switch(final_enabled if succeeded else False)
            self._sync_overview_nightlight_tile(final_enabled if succeeded else False, final_kelvin)
            self.nl_status.set_text(msg)

        def failed(err):
            if not self._nl_gate.is_current(token) or not widget_alive(self, self.panel):
                return
            self._nl_busy = False
            set_widgets_sensitive(widgets, True)
            if enabled_override is not None:
                self._sync_nl_switch(rollback_to)
            self.nl_status.set_text(str(err))

        self.panel.work(op, done, failed, commit=True)

    def _canvas_select(self, name: str):
        self.output.set_active_id(name)

    def _canvas_move(self, name: str, x: int, y: int):
        self._dragged_positions[name] = (int(x), int(y))
        if self.output.get_active_id() == name:
            with guarded(self, "guard"):
                self.x.set_value(x)
                self.y.set_value(y)

    def _rotation_changed(self, *_):
        if self.guard:
            return
        name = self.output.get_active_id()
        transform = self.rotation.get_active_id() or "normal"
        mode_str = self.mode.get_child().get_text().strip()
        m = re.match(r"(\d+)\s*[xX*×]\s*(\d+)", mode_str)
        if name and m:
            w, h = int(m.group(1)), int(m.group(2))
            if transform in ("90", "270", "flipped-90", "flipped-270"):
                w, h = h, w
            sc = max(0.5, self.scale.get_value() / 100.0)
            for item in self.canvas.outputs:
                if item["name"] == name:
                    item["width"], item["height"] = round(w / sc), round(h / sc)
                    break
            self.canvas.queue_draw()

    def _pos_spin_changed(self, *_):
        if self.guard:
            return
        name = self.output.get_active_id()
        if name:
            self.canvas.update_position(name, int(self.x.get_value()), int(self.y.get_value()))

    @staticmethod
    def add_to(parent, widget, expand=False):
        parent.pack_start(widget, expand, expand, 0)
        return widget

    @staticmethod
    def text(value):
        return Gtk.Label(label=value, xalign=0)

    @staticmethod
    def combo():
        combo = Gtk.ComboBoxText()
        for renderer in combo.get_cells():
            if isinstance(renderer, Gtk.CellRendererText):
                renderer.set_property("ellipsize", Pango.EllipsizeMode.END)
                renderer.set_property("max-width-chars", 32)
        return combo

    @staticmethod
    def button(title, callback):
        button = Gtk.Button(label=title)
        button.connect("clicked", lambda _: callback())
        return button

    def spin(self, parent, title, low, high, step, value):
        row = self.add_to(parent, Gtk.Box(spacing=8))
        self.add_to(row, self.text(title), True)
        spin = Gtk.SpinButton.new_with_range(low, high, step)
        spin.set_value(value)
        spin.set_width_chars(6)
        self.add_to(row, spin)
        return spin

    def refresh(self):
        if self.loading or self.busy or self.token:
            return
        self.loading = True
        self.refresh_button.set_sensitive(False)
        self.frozen = {widget: widget.get_sensitive() for widget in (self.form, self.apply_button)}
        self.form.set_sensitive(False)
        self.apply_button.set_sensitive(False)

        def done(state):
            self.loading = False
            self.frozen = {}
            self.refresh_button.set_sensitive(True)
            self.state = state
            supported = state.get("max_bpc_supported", False)
            self.depth.set_sensitive(supported)
            self.depth_note.set_text(
                tr("Sets Niri max-bpc; hardware may select a lower depth.", "设置位深上限；实际位深由显卡、接口与屏幕共同决定。") if supported else
                tr("Current Niri build does not expose max-bpc.", "当前 Niri 版本不支持 max-bpc，位深保持自动。"))
            prior = self.output.get_active_id()
            outputs = state.get("outputs") or []
            with guarded(self, "guard"):
                self.output.remove_all()
                canvas_items = []
                self._dragged_positions.clear()
                for output in outputs:
                    self.output.append(output["name"], output.get("description") or output["name"])
                    cur = output.get("current") or {}
                    mode_str = str(cur.get("mode") or "1920x1080@60")
                    w, h = 1920, 1080
                    m = re.match(r"(\d+)x(\d+)", mode_str)
                    if m:
                        w, h = int(m.group(1)), int(m.group(2))
                    if cur.get("transform") in ("90", "270", "flipped-90", "flipped-270"):
                        w, h = h, w
                    sc = float(cur.get("scale") or 1.0)
                    canvas_items.append({
                        "name": output["name"], "x": int(cur.get("x") or 0), "y": int(cur.get("y") or 0),
                        "width": round(w / max(0.5, sc)), "height": round(h / max(0.5, sc)),
                        "mode": mode_str, "scale": sc,
                    })
                names = [item["name"] for item in outputs]
                chosen = prior if prior in names else (names[0] if names else "")
                self.output.set_active_id(chosen)
                self.canvas.set_outputs(canvas_items, chosen)
            self.form.set_sensitive(bool(names))
            self.apply_button.set_sensitive(bool(names))
            self.notice.set_text("" if names else tr("No Niri outputs detected.", "未检测到 Niri 显示器。"))
            self.output_changed()
            if not getattr(self, "_nl_busy", False) and hasattr(self, "nl_switch") and hasattr(self, "_load_night_light"):
                self._load_night_light()
            pending = state.get("pending")
            if pending:
                self.wait_for_confirmation(pending["token"], max(0, pending["deadline"] - time.time()))

        def failed(error):
            self.loading = False
            self.refresh_button.set_sensitive(True)
            for widget, sensitive in self.frozen.items():
                widget.set_sensitive(sensitive)
            self.frozen = {}
            self.form.set_sensitive(False)
            self.apply_button.set_sensitive(False)
            self.notice.set_text(tr("Cannot read outputs: ", "无法读取屏幕：") + str(error))
        self.panel.work(backend.read_state, done, failed)

    def output_changed(self, *_):
        if self.guard:
            return
        output = next((item for item in self.state["outputs"] if item["name"] == self.output.get_active_id()), None)
        if not output:
            return
        self.canvas.selected = output["name"]
        self.canvas.queue_draw()
        values = dict(output.get("current") or {})
        saved = self.state.get("saved", {}).get(output["name"], {})
        if saved:
            values.update(saved)
        self.mode.remove_all()
        for mode in output.get("modes", []):
            value = mode["mode"] if isinstance(mode, dict) else mode
            self.mode.append_text(value)
        self.mode.get_child().set_text(values.get("mode") or "")
        with guarded(self, "guard"):
            self.scale.set_value(values.get("scale", 1) * 100)
            self.depth.set_active_id(str(values.get("max_bpc") or "auto") if self.state.get("max_bpc_supported") else "auto")
            self.rotation.set_active_id(values.get("transform") or "normal")
            self.x.set_value(values.get("x", 0))
            self.y.set_value(values.get("y", 0))
            self.vrr.set_active(bool(values.get("vrr")))
            self.vrr.set_sensitive(bool(output.get("vrr_supported")))
        actual = output.get("current") or {}
        self.current.set_text(tr("Current: ", "当前：") + f"{actual.get('mode') or '—'} · {actual.get('scale', 1) * 100:g}%")

    def draft(self):
        mode = self.mode.get_child().get_text().strip().replace("*", "x").replace("×", "x")
        mode = re.sub(r"\s*hz\s*$", "", mode, flags=re.IGNORECASE)
        depth_id = self.depth.get_active_id()
        return {"mode": mode, "scale": self.scale.get_value() / 100,
                "max_bpc": None if depth_id in (None, "", "auto") else int(depth_id),
                "transform": self.rotation.get_active_id(), "x": int(self.x.get_value()),
                "y": int(self.y.get_value()), "vrr": self.vrr.get_active()}

    def apply(self):
        if self.busy or self.token or self.loading:
            return
        name = self.output.get_active_id()
        if not name:
            return
        try:
            values = self.draft()
        except (TypeError, ValueError) as error:
            self.notice.set_text(str(error))
            return
        self.busy = True
        self.form.set_sensitive(False)
        self.apply_button.set_sensitive(False)
        self.refresh_button.set_sensitive(False)
        self.notice.set_text(tr("Validating and applying display settings…", "正在校验并应用屏幕设置…"))

        def done(token):
            self.busy = False
            self.wait_for_confirmation(token, 15)

        def failed(error):
            self.busy = False
            self.form.set_sensitive(True)
            self.apply_button.set_sensitive(True)
            self.refresh_button.set_sensitive(True)
            self.notice.set_text(tr("Could not apply: ", "无法应用：") + str(error))
        batch = {name: values}
        saved_map = self.state.get("saved", {})
        for other_name, (ox, oy) in self._dragged_positions.items():
            if other_name == name:
                continue
            other_out = next((item for item in self.state.get("outputs", []) if item["name"] == other_name), None)
            if not other_out or not other_out.get("current"):
                continue
            base_vals = dict(other_out["current"])
            if other_name in saved_map:
                base_vals.update(saved_map[other_name])
            base_vals["x"], base_vals["y"] = ox, oy
            batch[other_name] = base_vals
        apply_call = (lambda: backend.begin_apply_many(batch)) if len(batch) > 1 else (lambda: backend.begin_apply(name, values))
        self.panel.work(apply_call, done, failed, commit=True)

    def _focus_revert(self):
        src = self._focus_source
        self._focus_source = None
        if src is not None:
            self.panel.pending.discard(src)
        if widget_alive(self.revert_btn, self.panel):
            self.revert_btn.grab_focus()
        return GLib.SOURCE_REMOVE

    def wait_for_confirmation(self, token, seconds):
        self.stop_timer()
        self.token = token
        self.deadline = time.monotonic() + seconds
        self.form.set_sensitive(False)
        self.apply_button.set_sensitive(False)
        self.refresh_button.set_sensitive(False)
        self.keep_box.set_no_show_all(False)
        self.keep_box.show_all()
        self.keep_box.set_no_show_all(True)
        # Blind-safe recovery: default focus goes straight to Revert.
        self._focus_source = GLib.idle_add(self._focus_revert)
        self.panel.pending.add(self._focus_source)
        scroll = self.get_ancestor(Gtk.ScrolledWindow)
        if scroll:
            scroll.get_vadjustment().set_value(0)
        self.notice.set_text(tr("Check the screen, then keep or revert.", "请检查屏幕显示，确认保留或立即恢复。"))
        self.keep_label.set_text(tr("Keep these settings? ", "保留当前屏幕设置？") + f" {math.ceil(seconds)}s")
        self.timer = GLib.timeout_add(250, self.countdown)
        self.panel.pending.add(self.timer)

    def countdown(self):
        if not self.token or not self.panel.alive:
            if self.timer is not None:
                self.panel.pending.discard(self.timer)
                self.timer = None
            return GLib.SOURCE_REMOVE
        remaining = max(0, math.ceil(self.deadline - time.monotonic()))
        self.keep_label.set_text(tr("Keep these settings? ", "保留当前屏幕设置？") + f" {remaining}s")
        if remaining == 0:
            self.panel.pending.discard(self.timer)
            self.timer = None
            self.revert()
            return GLib.SOURCE_REMOVE
        return GLib.SOURCE_CONTINUE

    def stop_timer(self):
        if self.timer is not None:
            self.panel.pending.discard(self.timer)
            GLib.source_remove(self.timer)
            self.timer = None
        if self._focus_source is not None:
            self.panel.pending.discard(self._focus_source)
            GLib.source_remove(self._focus_source)
            self._focus_source = None

    def finish(self, keep):
        if not self.token or self.busy:
            return
        token = self.token
        self.busy = True
        self.keep_box.set_sensitive(False)

        def done(changed):
            self.stop_timer()
            self.token = None
            self.busy = False
            self.keep_box.hide()
            self.keep_box.set_sensitive(True)
            self.notice.set_text(tr("Display settings saved.", "屏幕设置已保存。") if keep and changed else tr("Previous display settings restored.", "已恢复原屏幕设置。"))
            self.form.set_sensitive(True)
            self.apply_button.set_sensitive(True)
            self.refresh_button.set_sensitive(True)
            self.refresh()
            if hasattr(self.panel, "refresh_system_info"):
                self.panel.refresh_system_info()

        def failed(error):
            self.busy = False
            self.keep_box.set_sensitive(True)
            self.notice.set_text(tr("Display operation failed: ", "屏幕操作失败：") + str(error))
        self.panel.work(lambda: backend.confirm(token) if keep else backend.revert(token), done, failed, commit=True)

    def keep(self):
        self.finish(True)

    def revert(self):
        self.finish(False)

    def closed(self, *_):
        self.token = None
        self.stop_timer()
