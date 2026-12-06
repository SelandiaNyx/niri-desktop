#!/usr/bin/env python3
"""1:1 Windows Wallpaper Engine right-hand Properties & Presets Inspector (Linux Native)."""
from __future__ import annotations

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gtk, Pango

from _panel_runtime import guarded, transient_window, widget_alive
from _panel_wallpaper_expr import eval_property_condition, rgba_from_prop
from control_widgets import pack, style
from i18n import tr
from system_controls import button, text
import wallpaper as backend
import wallpaper_options


class WallpaperInspectorPanel(Gtk.Box):
    """Windows Wallpaper Engine 1:1 Properties & Presets Inspector (Presets, Alignment, Audio, Video Color, Scene Props)."""

    def __init__(self, owner, initial_settings: dict):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        self.owner = owner
        self.current_item: dict | None = None
        self.props_serial = 0
        self._guard = False
        self._scene_widgets: dict[str, tuple[str, Gtk.Widget]] = {}
        self._scene_rows: list[tuple[str, Gtk.Widget]] = []  # (condition_expr, row_widget)

        # ---- 1. Presets Bar (1:1 Windows Wallpaper Engine Top Section) ----
        preset_card = pack(self, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        style(preset_card, "wp-prop-card")
        p_head = pack(preset_card, Gtk.Box(spacing=6))
        pack(p_head, text(tr("PRESETS", "预设"), "section-title"), True)
        self.import_win_btn = pack(p_head, button(tr("Import Win", "导入 Win"), self.on_import_windows))
        style(self.import_win_btn, "small-button")
        self.import_win_btn.set_tooltip_text(tr("Import saved properties from Windows Wallpaper Engine config.json",
                                                "从 Windows 版 Wallpaper Engine 的 config.json 导入历史壁纸预设"))

        p_row = pack(preset_card, Gtk.Box(spacing=4))
        self.preset_combo = pack(p_row, Gtk.ComboBoxText(), True)
        self.preset_combo.append("__default__", tr("Default", "默认属性"))
        self.preset_combo.set_active_id("__default__")
        self.preset_combo.connect("changed", self._on_preset_selected)

        self.save_preset_btn = pack(p_row, button(tr("Save", "保存"), self._open_save_preset_popover))
        style(self.save_preset_btn, "small-button")
        self.del_preset_btn = pack(p_row, button("×", self._delete_selected_preset))
        style(self.del_preset_btn, "small-button")
        self.del_preset_btn.set_tooltip_text(tr("Delete selected preset", "删除当前选中的预设"))
        self.del_preset_btn.set_sensitive(False)

        # Compact Save Preset Popover
        self._preset_popover = Gtk.Popover()
        style(self._preset_popover, "control-popover")
        self._preset_popover.set_relative_to(self.save_preset_btn)
        pop_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        pop_box.set_margin_top(8)
        pop_box.set_margin_bottom(8)
        pop_box.set_margin_start(8)
        pop_box.set_margin_end(8)
        pack(pop_box, text(tr("Save current wallpaper properties as preset:", "将当前壁纸属性保存为命名预设："), "hint"))
        self._preset_name_entry = pack(pop_box, Gtk.Entry())
        self._preset_name_entry.set_placeholder_text(tr("Preset name (e.g. Night / X-Ray)…", "输入预设名称（如：夜间 / 透视开启）…"))
        self._preset_name_entry.set_max_length(48)
        self._preset_name_entry.connect("activate", lambda *_: self._confirm_save_preset())
        pop_ok = pack(pop_box, button(tr("Save Preset", "确认保存预设"), self._confirm_save_preset))
        style(pop_ok, "accent-button")
        self._preset_popover.add(pop_box)

        # ---- 2. Core Per-Wallpaper Controls: Alignment & Live Audio ----
        core_card = pack(self, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        style(core_card, "wp-prop-card")
        pack(core_card, text(tr("PROPERTIES", "常规属性"), "section-title"))

        align_row = pack(core_card, Gtk.Box(spacing=8))
        pack(align_row, Gtk.Label(label=tr("Alignment", "对齐方式"), xalign=0), True)
        self.align_combo = pack(align_row, Gtk.ComboBoxText())
        for key, label_txt in (
            ("", tr("Global Default", "跟随全局默认")),
            ("fill", tr("Fill", "填充")),
            ("cover", tr("Cover", "覆盖")),
            ("stretch", tr("Stretch", "拉伸")),
            ("fit", tr("Fit", "完整显示")),
            ("center", tr("Center", "居中")),
            ("tile", tr("Tile", "平铺")),
        ):
            self.align_combo.append(key, label_txt)
        self.align_combo.set_active_id("")
        self.align_combo.connect("changed", self._on_alignment_changed)

        audio = initial_settings.get("audio") or {"muted": False, "volume": 100}
        audio_row = pack(core_card, Gtk.Box(spacing=6))
        self.audio_mute = pack(audio_row, Gtk.CheckButton(label=tr("Mute", "静音")))
        self.audio_mute.set_active(bool(audio.get("muted", False)))
        self.audio_mute.connect("toggled", lambda *_: self.owner._schedule_audio_save() if not self._guard else None)
        self.audio_volume = pack(audio_row, Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, 0, 100, 1), True)
        self.audio_volume.set_value(float(audio.get("volume", 100)))
        self.audio_volume.set_digits(0)
        self.audio_volume.set_size_request(90, -1)
        self.audio_volume.connect("value-changed", lambda *_: self.owner._schedule_audio_save() if not self._guard else None)

        # ---- 3. Video Properties & Color Options (Playback Rate, Brightness/Contrast/Saturation/Hue) ----
        self.video_card = pack(self, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        style(self.video_card, "wp-prop-card")
        self.video_card.set_no_show_all(True)
        self.video_card.hide()

        v_head = pack(self.video_card, Gtk.Box(spacing=6))
        pack(v_head, text(tr("VIDEO & COLOR OPTIONS", "视频播放与颜色选项"), "section-title"), True)
        v_reset = pack(v_head, button(tr("Reset", "重置"), self._reset_video_props))
        style(v_reset, "small-button")

        self.vid_speed = self._add_slider_row(self.video_card, tr("Playback rate", "播放速率"), 0.25, 2.0, 0.05, 1.0, digits=2)

        color_exp = pack(self.video_card, Gtk.Expander(label=tr("Color options", "颜色选项（亮度 / 对比度 / 饱和度 / 色相）")))
        color_exp.set_expanded(True)
        color_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
        color_box.set_margin_top(4)
        self.vid_brightness = self._add_slider_row(color_box, tr("Brightness", "亮度"), -100, 100, 1, 0, digits=0)
        self.vid_contrast = self._add_slider_row(color_box, tr("Contrast", "对比度"), -100, 100, 1, 0, digits=0)
        self.vid_saturation = self._add_slider_row(color_box, tr("Saturation", "饱和度"), -100, 100, 1, 0, digits=0)
        self.vid_hue = self._add_slider_row(color_box, tr("Hue shift", "色相偏移"), -100, 100, 1, 0, digits=0)
        color_exp.add(color_box)

        self.vid_apply_btn = pack(self.video_card, button(tr("Apply video properties", "应用视频与颜色属性"), self.save_video_properties))
        style(self.vid_apply_btn, "accent-button")

        # ---- 4. Dynamic Scene / Web Properties (Full project.json + LWE merge, order, groups, conditions) ----
        self.scene_props_box = pack(self, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        style(self.scene_props_box, "wp-prop-card")
        self.scene_props_box.set_no_show_all(True)
        self.scene_props_box.hide()

        sp_head = pack(self.scene_props_box, Gtk.Box(spacing=6))
        pack(sp_head, text(tr("SCENE PROPERTIES", "场景自定义属性"), "section-title"), True)
        self.scene_props_reset_btn = pack(sp_head, button(tr("Reset", "重置默认"), self.reset_scene_properties))
        style(self.scene_props_reset_btn, "small-button")

        self.scene_props_list = pack(self.scene_props_box, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        self.scene_props_apply_btn = pack(self.scene_props_box, button(tr("Apply properties", "应用场景属性"), self.save_scene_properties))
        style(self.scene_props_apply_btn, "accent-button")

        # ---- 5. Clickable Tags & Description ----
        self.tags_section = pack(self, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4))
        pack(self.tags_section, text(tr("TAGS & DETAILS", "标签与简介"), "section-title"))
        self.tags_flow = pack(self.tags_section, Gtk.FlowBox())
        self.tags_flow.set_selection_mode(Gtk.SelectionMode.NONE)
        self.tags_flow.set_max_children_per_line(4)
        self.tags_flow.set_column_spacing(4)
        self.tags_flow.set_row_spacing(4)
        self.desc_body = pack(self.tags_section, text("", "hint"))
        self.desc_body.set_max_width_chars(34)

    @staticmethod
    def _add_slider_row(parent, label_txt: str, lo: float, hi: float, step: float, default: float, *, digits: int = 0) -> Gtk.Scale:
        row = pack(parent, Gtk.Box(spacing=6))
        lbl = pack(row, Gtk.Label(label=label_txt, xalign=0))
        lbl.set_size_request(78, -1)
        lbl.set_ellipsize(Pango.EllipsizeMode.END)
        sc = pack(row, Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, lo, hi, step), True)
        sc.set_digits(digits)
        sc.set_value_pos(Gtk.PositionType.RIGHT)
        sc.set_value(default)
        return sc

    # ------------------------------------------------------------------
    # Bind Selected Wallpaper (Local or Remote)
    # ------------------------------------------------------------------
    def clear(self) -> None:
        self.current_item = None
        self.props_serial += 1
        self._guard = True
        try:
            self.preset_combo.remove_all()
            self.preset_combo.append("__default__", tr("Default", "默认属性"))
            self.preset_combo.set_active_id("__default__")
            self.align_combo.set_active_id("")
        finally:
            self._guard = False
        self.save_preset_btn.set_sensitive(False)
        self.del_preset_btn.set_sensitive(False)
        self.align_combo.set_sensitive(False)
        self.video_card.hide()
        self.scene_props_box.hide()
        self.render_tags([], "")

    def load_for_item(self, item: dict | None, *, settings: dict | None = None) -> None:
        if not item:
            self.clear()
            return
        self.current_item = item
        st = settings if settings is not None else backend.load_settings()
        path = item["path"]
        wp_props = (st.get("wallpaper_properties") or {}).get(path) or dict(wallpaper_options.WALLPAPER_PROPS_DEFAULT)
        preset_map = (st.get("presets") or {}).get(path) or {}

        self._guard = True
        try:
            self._populate_presets_locked(preset_map)
            self.align_combo.set_active_id(wp_props.get("alignment") or "")
            self.align_combo.set_sensitive(True)
            self.save_preset_btn.set_sensitive(True)

            is_video = item.get("type") == "video"
            if is_video:
                eff_speed = wp_props.get("speed")
                if eff_speed is None:
                    eff_speed = (st.get("engine") or {}).get("speed", 1.0)
                self.vid_speed.set_value(float(eff_speed))
                self.vid_brightness.set_value(float(wp_props.get("brightness", 0)))
                self.vid_contrast.set_value(float(wp_props.get("contrast", 0)))
                self.vid_saturation.set_value(float(wp_props.get("saturation", 0)))
                self.vid_hue.set_value(float(wp_props.get("hue", 0)))
                self.video_card.set_no_show_all(False)
                self.video_card.show_all()
            else:
                self.video_card.set_no_show_all(True)
                self.video_card.hide()
        finally:
            self._guard = False

        self.render_tags(item.get("tags") or [], "")
        self._load_scene_properties(item, saved_map=(st.get("scene_properties") or {}).get(path, {}))

    def _populate_presets_locked(self, preset_map: dict, active: str = "__default__") -> None:
        self.preset_combo.remove_all()
        self.preset_combo.append("__default__", tr("Default", "默认属性"))
        for pname in sorted(preset_map.keys()):
            self.preset_combo.append(pname, pname)
        self.preset_combo.set_active_id(active if active in preset_map else "__default__")
        self.del_preset_btn.set_sensitive(active in preset_map)

    def render_tags(self, tags: list[str], description: str = "") -> None:
        for ch in self.tags_flow.get_children():
            ch.destroy()
        for t in (tags or [])[:12]:
            btn = button(f"#{t}", lambda tag=t: self.owner._filter_by_tag(tag))
            style(btn, "wp-tag-chip")
            self.tags_flow.add(btn)
        self.tags_flow.show_all()
        self.desc_body.set_text(description[:320] + ("…" if len(description) > 320 else "") if description else "")
        self.desc_body.set_visible(bool(description))

    # ------------------------------------------------------------------
    # Dynamic Scene / Web Properties + Live Condition Visibility
    # ------------------------------------------------------------------
    def _load_scene_properties(self, item: dict, *, saved_map: dict) -> None:
        self.props_serial += 1
        serial = self.props_serial
        for child in self.scene_props_list.get_children():
            child.destroy()
        self._scene_widgets.clear()
        self._scene_rows.clear()
        if not item or item.get("type") not in ("scene", "web"):
            self.scene_props_box.set_no_show_all(True)
            self.scene_props_box.hide()
            return
        assets = self.owner.assets.get_text().strip()

        def done(props):
            if serial != self.props_serial or not widget_alive(self, self.owner.panel):
                return
            self._build_scene_widgets(props, saved_map)

        def failed(_err):
            if serial != self.props_serial or not widget_alive(self, self.owner.panel):
                return
            self.scene_props_box.set_no_show_all(True)
            self.scene_props_box.hide()

        self.owner.panel.work(
            lambda: backend.list_scene_properties(item["path"], assets=assets),
            done,
            failed,
        )

    def _build_scene_widgets(self, props: list[dict], saved_map: dict) -> None:
        for child in self.scene_props_list.get_children():
            child.destroy()
        self._scene_widgets.clear()
        self._scene_rows.clear()
        if not props:
            self.scene_props_box.set_no_show_all(True)
            self.scene_props_box.hide()
            return

        for prop in props:
            key, kind = prop["key"], prop["kind"]
            cond = prop.get("condition") or ""
            label_txt = prop.get("label") or key

            if kind in ("group", "text"):
                clean_heading = label_txt.strip("-=_• \t")
                if not clean_heading or clean_heading.lower() == "spacer":
                    continue
                hdr = Gtk.Label(label=clean_heading, xalign=0)
                hdr.set_ellipsize(Pango.EllipsizeMode.END)
                hdr.set_max_width_chars(34)
                style(hdr, "wp-prop-group")
                pack(self.scene_props_list, hdr)
                self._scene_rows.append((cond, hdr))
                continue

            cur = saved_map.get(key, prop.get("value", ""))
            row = pack(self.scene_props_list, Gtk.Box(spacing=6))
            lbl = pack(row, Gtk.Label(label=label_txt, xalign=0), True)
            lbl.set_ellipsize(Pango.EllipsizeMode.END)
            lbl.set_max_width_chars(18)
            lbl.set_tooltip_text(label_txt)

            if kind == "boolean":
                sw_w = pack(row, Gtk.Switch())
                sw_w.set_active(str(cur).strip().lower() in ("1", "true", "yes"))
                sw_w.connect("notify::active", lambda *_: self._refresh_conditions())
                self._scene_widgets[key] = (kind, sw_w)
            elif kind == "slider":
                lo = prop["min"] if prop["min"] is not None else 0.0
                hi = prop["max"] if prop["max"] is not None else 100.0
                step = prop["step"] if prop["step"] and prop["step"] > 0 else 1.0
                if hi <= lo:
                    hi = lo + 100.0
                sc = pack(row, Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, lo, hi, step))
                sc.set_size_request(128, -1)
                sc.set_digits(2 if step < 0.1 else (1 if step < 1.0 else 0))
                sc.set_value_pos(Gtk.PositionType.RIGHT)
                try:
                    sc.set_value(max(lo, min(hi, float(cur))))
                except (TypeError, ValueError):
                    sc.set_value(lo)
                sc.connect("value-changed", lambda *_: self._refresh_conditions())
                self._scene_widgets[key] = (kind, sc)
            elif kind == "color":
                cb = pack(row, Gtk.ColorButton())
                cb.set_rgba(rgba_from_prop(cur))
                self._scene_widgets[key] = (kind, cb)
            elif kind == "combo" and prop.get("options"):
                combo = pack(row, Gtk.ComboBoxText())
                for opt_k, opt_v in prop["options"]:
                    combo.append(opt_k, opt_v)
                if not combo.set_active_id(str(cur)) and prop["options"]:
                    combo.set_active_id(prop["options"][0][0])
                combo.connect("changed", lambda *_: self._refresh_conditions())
                self._scene_widgets[key] = (kind, combo)
            elif kind in ("file", "scenetexture"):
                ent = pack(row, Gtk.Entry())
                ent.set_width_chars(10)
                ent.set_text(str(cur))
                pick = pack(row, button("…", lambda e=ent: self._pick_texture_file(e)))
                style(pick, "small-button")
                self._scene_widgets[key] = ("text", ent)
            else:
                ent = pack(row, Gtk.Entry())
                ent.set_width_chars(12)
                ent.set_text(str(cur))
                ent.connect("changed", lambda *_: self._refresh_conditions())
                self._scene_widgets[key] = ("text", ent)

            self._scene_rows.append((cond, row))

        self.scene_props_box.set_no_show_all(False)
        self.scene_props_box.show_all()
        self._refresh_conditions()

    def _pick_texture_file(self, entry: Gtk.Entry) -> None:
        dlg = Gtk.FileChooserDialog(
            title=tr("Choose texture / file", "选择自定义图片或文件"),
            transient_for=transient_window(self.owner.panel),
            action=Gtk.FileChooserAction.OPEN,
        )
        dlg.add_buttons(tr("Cancel", "取消"), Gtk.ResponseType.CANCEL, tr("Select", "选择"), Gtk.ResponseType.OK)
        resp = dlg.run()
        chosen = dlg.get_filename()
        dlg.destroy()
        if resp == Gtk.ResponseType.OK and chosen:
            entry.set_text(chosen)

    def collect_scene_values(self) -> dict[str, str]:
        values: dict[str, str] = {}
        for key, (kind, widget) in self._scene_widgets.items():
            if kind == "boolean":
                values[key] = "1" if widget.get_active() else "0"
            elif kind == "slider":
                values[key] = f"{widget.get_value():.4f}".rstrip("0").rstrip(".") or "0"
            elif kind == "color":
                c = widget.get_rgba()
                values[key] = f"{c.red:.4f} {c.green:.4f} {c.blue:.4f}"
            elif kind == "combo":
                val = widget.get_active_id()
                if val is not None:
                    values[key] = val
            else:
                values[key] = widget.get_text().strip()
        return values

    def collect_wallpaper_props(self) -> dict:
        out = {
            "alignment": self.align_combo.get_active_id() or "",
            "speed": None,
            "brightness": 0,
            "contrast": 0,
            "saturation": 0,
            "hue": 0,
            "schemecolor": "",
        }
        if self.current_item and self.current_item.get("type") == "video":
            out["speed"] = round(float(self.vid_speed.get_value()), 2)
            out["brightness"] = int(round(self.vid_brightness.get_value()))
            out["contrast"] = int(round(self.vid_contrast.get_value()))
            out["saturation"] = int(round(self.vid_saturation.get_value()))
            out["hue"] = int(round(self.vid_hue.get_value()))
        return out

    def _refresh_conditions(self) -> None:
        if not self._scene_rows:
            return
        vals = self.collect_scene_values()
        for cond, widget in self._scene_rows:
            vis = eval_property_condition(cond, vals) if cond else True
            widget.set_no_show_all(not vis)
            widget.set_visible(vis)

    # ------------------------------------------------------------------
    # Save / Reset Properties & Presets Actions
    # ------------------------------------------------------------------
    def _on_alignment_changed(self, _combo) -> None:
        if self._guard or not self.current_item or self.owner.busy:
            return
        self.save_video_properties(quiet_msg=tr("Alignment updated.", "对齐方式已更新。"))

    def save_video_properties(self, quiet_msg: str | None = None) -> None:
        if not self.current_item or self.owner.busy:
            return
        target = self.current_item["path"]
        props = self.collect_wallpaper_props()
        self.owner.busy = True
        self.owner.availability()

        def done(_res):
            self.owner.busy = False
            self.owner.availability()
            self.owner.notice.set_text(quiet_msg or tr("Video & color properties applied!", "视频与颜色属性已应用生效！"))

        self.owner.panel.work(lambda: backend.set_wallpaper_properties(target, props), done, self.owner.failed, commit=True)

    def _reset_video_props(self) -> None:
        if not self.current_item or self.owner.busy:
            return
        self._guard = True
        try:
            self.vid_speed.set_value(1.0)
            self.vid_brightness.set_value(0)
            self.vid_contrast.set_value(0)
            self.vid_saturation.set_value(0)
            self.vid_hue.set_value(0)
        finally:
            self._guard = False
        self.save_video_properties(quiet_msg=tr("Video & color options reset.", "视频与颜色选项已重置默认。"))

    def save_scene_properties(self) -> None:
        if not self.current_item or self.owner.busy:
            return
        values = self.collect_scene_values()
        target_path = self.current_item["path"]
        self.owner.busy = True
        self.owner.availability()

        def done(_res):
            self.owner.busy = False
            self.owner.availability()
            self.owner.notice.set_text(tr("Scene properties applied!", "场景自定义属性已生效！"))

        self.owner.panel.work(lambda: backend.set_scene_properties(target_path, values), done, self.owner.failed, commit=True)

    def reset_scene_properties(self) -> None:
        if not self.current_item or self.owner.busy:
            return
        target = self.current_item
        self.owner.busy = True
        self.owner.availability()

        def done(_res):
            self.owner.busy = False
            self.owner.availability()
            self._load_scene_properties(target, saved_map={})
            self.owner.notice.set_text(tr("Scene properties reset.", "场景属性已重置默认。"))

        self.owner.panel.work(lambda: backend.set_scene_properties(target["path"], {}), done, self.owner.failed, commit=True)

    def _open_save_preset_popover(self) -> None:
        if not self.current_item:
            return
        cur = self.preset_combo.get_active_id()
        self._preset_name_entry.set_text("" if not cur or cur == "__default__" else cur)
        self._preset_popover.show_all()
        self._preset_popover.popup()
        self._preset_name_entry.grab_focus()

    def _confirm_save_preset(self) -> None:
        name = self._preset_name_entry.get_text().strip()
        if not name or not self.current_item or self.owner.busy:
            return
        self._preset_popover.popdown()
        target = self.current_item["path"]
        payload = {
            "scene_properties": self.collect_scene_values(),
            "wallpaper_properties": self.collect_wallpaper_props(),
            "audio": {"muted": self.audio_mute.get_active(), "volume": int(round(self.audio_volume.get_value()))},
        }
        self.owner.busy = True
        self.owner.availability()

        def done(wp_presets):
            self.owner.busy = False
            self.owner.availability()
            if self.current_item and self.current_item.get("path") == target:
                with guarded(self, "_guard"):
                    self._populate_presets_locked(wp_presets, active=name)
            self.owner.notice.set_text(tr(f"Saved preset '{name}'.", f"预设「{name}」已保存！"))

        self.owner.panel.work(lambda: backend.save_preset(target, name, payload), done, self.owner.failed, commit=True)

    def _on_preset_selected(self, combo: Gtk.ComboBoxText) -> None:
        if self._guard or not self.current_item or self.owner.busy:
            return
        name = combo.get_active_id() or "__default__"
        self.del_preset_btn.set_sensitive(name != "__default__")
        if name == "__default__":
            return
        target = self.current_item
        self.owner.busy = True
        self.owner.availability()

        def done(applied):
            self.owner.busy = False
            self.owner.availability()
            if not (self.current_item and self.current_item.get("path") == target["path"]):
                return
            with guarded(self, "_guard"):
                if isinstance(applied.get("audio"), dict):
                    self.audio_mute.set_active(bool(applied["audio"].get("muted", False)))
                    self.audio_volume.set_value(float(applied["audio"].get("volume", 100)))
                wp = applied.get("wallpaper_properties") or dict(wallpaper_options.WALLPAPER_PROPS_DEFAULT)
                self.align_combo.set_active_id(wp.get("alignment") or "")
                if target.get("type") == "video":
                    self.vid_speed.set_value(float(wp["speed"]) if wp.get("speed") is not None else 1.0)
                    self.vid_brightness.set_value(float(wp.get("brightness", 0)))
                    self.vid_contrast.set_value(float(wp.get("contrast", 0)))
                    self.vid_saturation.set_value(float(wp.get("saturation", 0)))
                    self.vid_hue.set_value(float(wp.get("hue", 0)))
            self._load_scene_properties(target, saved_map=applied.get("scene_properties") or {})
            self.owner.notice.set_text(tr(f"Applied preset '{name}'!", f"已切换并应用预设「{name}」！"))

        self.owner.panel.work(lambda: backend.apply_preset(target["path"], name), done, self.owner.failed, commit=True)

    def _delete_selected_preset(self) -> None:
        if not self.current_item or self.owner.busy:
            return
        name = self.preset_combo.get_active_id()
        if not name or name == "__default__":
            return
        target = self.current_item["path"]
        self.owner.busy = True
        self.owner.availability()

        def done(wp_presets):
            self.owner.busy = False
            self.owner.availability()
            if self.current_item and self.current_item.get("path") == target:
                with guarded(self, "_guard"):
                    self._populate_presets_locked(wp_presets, active="__default__")
            self.owner.notice.set_text(tr(f"Deleted preset '{name}'.", f"已删除预设「{name}」。"))

        self.owner.panel.work(lambda: backend.delete_preset(target, name), done, self.owner.failed, commit=True)

    def on_import_windows(self) -> None:
        if self.owner.busy:
            return
        self.owner.busy = True
        self.owner.availability()

        def done(res):
            self.owner.busy = False
            self.owner.availability()
            n = int(res.get("imported") or 0)
            if n:
                if self.current_item:
                    self.load_for_item(self.current_item)
                self.owner.notice.set_text(tr(f"Imported {n} Windows presets!", f"成功从 Windows 配置导入 {n} 项壁纸预设！"))
            else:
                self.owner.notice.set_text(tr("No matching Windows Wallpaper Engine config.json presets found.",
                                              "未在 Steam 目录找到匹配的 Windows 预设配置。"))

        self.owner.panel.work(backend.import_windows_presets, done, self.owner.failed, commit=True)
