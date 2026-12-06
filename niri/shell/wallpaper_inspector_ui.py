#!/usr/bin/env python3
"""1:1 Windows Wallpaper Engine right-hand Properties, Presets & Audio/Compat Inspector (Linux Native)."""
from __future__ import annotations

import logging

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gtk, Pango

from _panel_runtime import guarded, reload_app_theme, transient_window, widget_alive
from _panel_wallpaper_expr import eval_property_condition, rgba_from_prop
from control_widgets import pack, style
from i18n import tr
from system_controls import button, text
import wallpaper as backend
from wallpaper_filters_ui import is_audio_reactive
import wallpaper_options

_LOG = logging.getLogger(__name__)
_PROP_SEARCH_THRESHOLD = 6


class WallpaperInspectorPanel(Gtk.Box):
    """Wallpaper Engine 1:1 right-column Properties & Audio/Compatibility Inspector."""

    def __init__(self, owner, initial_settings: dict):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self.owner = owner
        self.current_item: dict | None = None
        self.props_serial = 0
        self._guard = False
        self._scene_widgets: dict[str, tuple[str, Gtk.Widget]] = {}
        self._scene_rows: list[tuple[str, Gtk.Widget]] = []  # (condition_expr, row_widget)
        self._scene_row_meta: list[tuple[bool, str]] = []  # (is_heading, search_haystack)
        self._engine_cfg: dict = dict(initial_settings.get("engine") or wallpaper_options.ENGINE)

        # ---- 1. Playback & Display Quick Controls ----
        core_card = pack(self, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=5))
        style(core_card, "wp-prop-card")
        pack(core_card, text(tr("PLAYBACK & DISPLAY", "播放与显示"), "section-title"))

        align_row = pack(core_card, Gtk.Box(spacing=6))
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
        audio_row = pack(core_card, Gtk.Box(spacing=4))
        self.audio_mute = pack(audio_row, Gtk.CheckButton(label=tr("Mute", "静音")))
        self.audio_mute.set_active(bool(audio.get("muted", False)))
        self.audio_mute.connect("toggled", self._on_audio_widget_changed)
        self.audio_volume = pack(audio_row, Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, 0, 100, 1), True)
        self.audio_volume.set_value(float(audio.get("volume", 100)))
        self.audio_volume.set_digits(0)
        self.audio_volume.set_draw_value(False)
        self.audio_volume.set_size_request(80, -1)
        self.audio_volume.connect("value-changed", self._on_audio_widget_changed)
        self.audio_vol_lbl = pack(audio_row, Gtk.Label(label=f"{int(round(self.audio_volume.get_value()))}%"))
        self.audio_vol_lbl.set_width_chars(4)
        style(self.audio_vol_lbl, "wp-card-meta")

        # ---- 2. Presets Bar (1:1 Wallpaper Engine Presets Strip) ----
        preset_card = pack(self, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=5))
        style(preset_card, "wp-prop-card")
        p_head = pack(preset_card, Gtk.Box(spacing=4))
        pack(p_head, text(tr("PRESETS", "预设"), "section-title"), True)
        self.reset_all_props_btn = pack(p_head, button(tr("Reset", "重置默认"), self._reset_current_defaults))
        style(self.reset_all_props_btn, "small-button")
        self.reset_all_props_btn.set_sensitive(False)
        self.import_win_btn = pack(p_head, button(tr("Import Win", "导入 Win"), self.on_import_windows))
        style(self.import_win_btn, "small-button")
        self.import_win_btn.set_tooltip_text(
            tr("Import saved properties from Windows Wallpaper Engine config.json",
               "从 Windows 版 Wallpaper Engine 的 config.json 导入历史壁纸预设")
        )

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

        self._preset_popover = Gtk.Popover()
        style(self._preset_popover, "control-popover")
        self._preset_popover.set_relative_to(self.save_preset_btn)
        pop_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        for side in ("top", "bottom", "start", "end"):
            getattr(pop_box, f"set_margin_{side}")(8)
        pack(pop_box, text(tr("Save current wallpaper properties as preset:", "将当前壁纸属性保存为命名预设："), "hint"))
        self._preset_name_entry = pack(pop_box, Gtk.Entry())
        self._preset_name_entry.set_placeholder_text(tr("Preset name (e.g. Night)…", "输入预设名称（如：夜间）…"))
        self._preset_name_entry.set_max_length(48)
        self._preset_name_entry.connect("activate", lambda *_: self._confirm_save_preset())
        pop_ok = pack(pop_box, button(tr("Save Preset", "确认保存预设"), self._confirm_save_preset))
        style(pop_ok, "accent-button")
        self._preset_popover.add(pop_box)

        # ---- 3. Video Properties & Color Options ----
        self.video_card = pack(self, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=5))
        style(self.video_card, "wp-prop-card")
        self.video_card.set_no_show_all(True)
        self.video_card.hide()

        v_head = pack(self.video_card, Gtk.Box(spacing=6))
        pack(v_head, text(tr("VIDEO & COLOR OPTIONS", "视频播放与颜色选项"), "section-title"), True)
        v_reset = pack(v_head, button(tr("Reset", "重置"), self._reset_video_props))
        style(v_reset, "small-button")

        self.vid_speed = self._add_slider_row(self.video_card, tr("Playback rate", "播放速度"), 0.25, 2.0, 0.05, 1.0, digits=2)
        color_exp = pack(self.video_card, Gtk.Expander(label=tr("Color options", "颜色调整（亮度 / 对比度 / 饱和度 / 色相）")))
        color_exp.set_expanded(False)
        color_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
        color_box.set_margin_top(4)
        self.vid_brightness = self._add_slider_row(color_box, tr("Brightness", "亮度"), -100, 100, 1, 0, digits=0)
        self.vid_contrast = self._add_slider_row(color_box, tr("Contrast", "对比度"), -100, 100, 1, 0, digits=0)
        self.vid_saturation = self._add_slider_row(color_box, tr("Saturation", "饱和度"), -100, 100, 1, 0, digits=0)
        self.vid_hue = self._add_slider_row(color_box, tr("Hue shift", "色相偏移"), -100, 100, 1, 0, digits=0)
        color_exp.add(color_box)

        self.vid_apply_btn = pack(self.video_card, button(tr("Apply video properties", "应用视频与颜色属性"), self.save_video_properties))
        style(self.vid_apply_btn, "accent-button")

        # ---- 4. Dynamic Scene / Web Properties + Search (>6 props) ----
        self.scene_props_box = pack(self, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=5))
        style(self.scene_props_box, "wp-prop-card")
        self.scene_props_box.set_no_show_all(True)
        self.scene_props_box.hide()

        sp_head = pack(self.scene_props_box, Gtk.Box(spacing=6))
        self.scene_props_title = pack(sp_head, text(tr("SCENE PROPERTIES", "场景自定义属性"), "section-title"), True)
        self.scene_props_reset_btn = pack(sp_head, button(tr("Reset", "重置默认"), self.reset_scene_properties))
        style(self.scene_props_reset_btn, "small-button")

        self.scene_search = pack(self.scene_props_box, Gtk.SearchEntry())
        self.scene_search.set_placeholder_text(tr("Filter properties…", "搜索场景属性…"))
        self.scene_search.connect("changed", lambda *_: self._refresh_conditions())
        self.scene_search.set_no_show_all(True)
        self.scene_search.hide()

        self.scene_props_list = pack(self.scene_props_box, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=5))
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
        self.desc_body.set_max_width_chars(32)

        # ---- 6. Separate Audio & Compatibility Sub-Tab Body ----
        self.compat_panel = self._build_compat_panel(initial_settings)

    def _build_compat_panel(self, initial_settings: dict) -> Gtk.Box:
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        eng = initial_settings.get("engine") or wallpaper_options.ENGINE

        # Global quick engine / playback tuning
        eng_card = pack(box, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=5))
        style(eng_card, "wp-prop-card")
        pack(eng_card, text(tr("ENGINE & AUDIO TUNING", "播放参数与主题联动"), "section-title"))

        fps_row = pack(eng_card, Gtk.Box(spacing=6))
        pack(fps_row, Gtk.Label(label=tr("FPS limit", "FPS 限制"), xalign=0), True)
        self.quick_fps = pack(fps_row, Gtk.ComboBoxText())
        for fps in wallpaper_options.ENGINE_FPS:
            self.quick_fps.append(str(fps), f"{fps} FPS")
        self.quick_fps.set_active_id(str(eng.get("fps", 60)))

        self.quick_speed = self._add_slider_row(
            eng_card, tr("Global speed", "播放速度"), 0.25, 2.0, 0.05, float(eng.get("speed", 1.0)), digits=2,
        )

        mode_row = pack(eng_card, Gtk.Box(spacing=6))
        pack(mode_row, Gtk.Label(label=tr("Play mode", "播放模式"), xalign=0), True)
        self.quick_layer = pack(mode_row, Gtk.ComboBoxText())
        self.quick_layer.append("bottom", tr("Interactive (bottom)", "交互模式 (支持视差)"))
        self.quick_layer.append("background", tr("Backdrop (overview)", "概览背景模式"))
        self.quick_layer.set_active_id(str(eng.get("layer", "bottom")))

        self.quick_auto_mute = pack(eng_card, Gtk.CheckButton(label=tr("Auto-mute when apps play audio", "其他应用发声时自动静音")))
        self.quick_auto_mute.set_active(bool(eng.get("auto_mute", False)))

        self.quick_theme_sync = pack(eng_card, Gtk.CheckButton(label=tr("Auto-extract wallpaper theme color", "自动提取壁纸配色")))
        try:
            import appearance
            self.quick_theme_sync.set_active(bool(appearance.load_settings().get("wallpaper_colors", False)))
        except (ImportError, OSError, ValueError) as exc:
            _LOG.debug("Could not read appearance wallpaper_colors flag: %s", exc)
        self.quick_theme_sync.connect("toggled", self._on_quick_theme_sync)

        apply_eng_btn = pack(eng_card, button(tr("Apply playback settings", "应用播放参数"), self._apply_quick_engine))
        style(apply_eng_btn, "small-button")

        # Compatibility status card
        compat_card = pack(box, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4))
        style(compat_card, "wp-prop-card")
        pack(compat_card, text(tr("COMPATIBILITY", "后端与兼容状态"), "section-title"))
        self.compat_backend_lbl = pack(compat_card, text(tr("No wallpaper selected.", "未选中壁纸。"), "hint"))
        self.compat_backend_lbl.set_max_width_chars(32)
        self.compat_audio_lbl = pack(compat_card, text("", "hint"))
        self.compat_audio_lbl.set_max_width_chars(32)
        self.compat_notices_lbl = pack(compat_card, text("", "hint"))
        self.compat_notices_lbl.set_max_width_chars(32)

        # Content rating card (including local file rating editor!)
        rate_card = pack(box, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=5))
        style(rate_card, "wp-prop-card")
        pack(rate_card, text(tr("AGE RATING", "内容分级"), "section-title"))
        self.compat_rating_lbl = pack(rate_card, text(tr("Select a wallpaper to view rating.", "选择壁纸查看分级来源。"), "hint"))
        self.compat_rating_lbl.set_max_width_chars(32)

        self.local_rating_row = pack(rate_card, Gtk.Box(spacing=6))
        pack(self.local_rating_row, Gtk.Label(label=tr("Local label", "本地标记"), xalign=0), True)
        self.local_rating_combo = pack(self.local_rating_row, Gtk.ComboBoxText())
        for rk, rlabel in (
            ("everyone", tr("Everyone", "全年龄")),
            ("questionable", tr("Questionable", "敏感 / 青少年")),
            ("mature", tr("Mature (18+)", "成人 (18+)")),
        ):
            self.local_rating_combo.append(rk, rlabel)
        self.local_rating_combo.set_active_id("everyone")
        self.local_rating_save = pack(self.local_rating_row, button(tr("Set", "保存"), self._save_local_rating))
        style(self.local_rating_save, "small-button")
        self.local_rating_row.set_no_show_all(True)
        self.local_rating_row.hide()
        return box

    def _on_audio_widget_changed(self, *_args) -> None:
        self.audio_vol_lbl.set_text(f"{int(round(self.audio_volume.get_value()))}%")
        sync_fn = getattr(self.owner, "_sync_footer_mute_btn", None)
        if callable(sync_fn):
            sync_fn()
        if not self._guard:
            self.owner._schedule_audio_save()

    def _apply_quick_engine(self) -> None:
        if getattr(self.owner, "busy", False):
            return
        cur = dict(backend.load_settings().get("engine") or wallpaper_options.ENGINE)
        cur["fps"] = int(self.quick_fps.get_active_id() or "60")
        cur["speed"] = round(float(self.quick_speed.get_value()), 2)
        cur["layer"] = self.quick_layer.get_active_id() or "bottom"
        cur["auto_mute"] = self.quick_auto_mute.get_active()
        apply_fn = getattr(self.owner, "apply_engine_config", None)
        if callable(apply_fn):
            apply_fn(cur)

    def _on_quick_theme_sync(self, btn: Gtk.CheckButton) -> None:
        if self._guard:
            return
        desired = btn.get_active()
        btn.set_sensitive(False)

        def work():
            import appearance
            cur = appearance.load_settings()
            cur["wallpaper_colors"] = desired
            appearance.apply_settings(cur)

        def done(_res):
            if not widget_alive(btn, self.owner.panel):
                return
            btn.set_sensitive(True)
            sv = getattr(self.owner, "settings_view", None)
            if sv is not None and hasattr(sv, "sync_theme_switch"):
                sv.sync_theme_switch(desired)
            reload_app_theme(self.owner.panel, logger=_LOG)
            notice = getattr(self.owner, "notice", None)
            if notice is not None:
                notice.set_text(tr("Wallpaper theme color sync updated.", "壁纸取色联动已更新。"))

        def failed(err):
            if widget_alive(btn, self.owner.panel):
                with guarded(self, "_guard"):
                    btn.set_active(not desired)
                btn.set_sensitive(True)
            fail_fn = getattr(self.owner, "failed", None)
            if callable(fail_fn):
                fail_fn(err)

        self.owner.panel.work(work, done, failed, commit=True)

    def sync_engine_widgets(self, cfg: dict) -> None:
        with guarded(self, "_guard"):
            if cfg.get("fps") is not None:
                self.quick_fps.set_active_id(str(cfg["fps"]))
            if cfg.get("speed") is not None:
                self.quick_speed.set_value(float(cfg["speed"]))
            if cfg.get("layer"):
                self.quick_layer.set_active_id(str(cfg["layer"]))
            if "auto_mute" in cfg:
                self.quick_auto_mute.set_active(bool(cfg["auto_mute"]))

    def sync_theme_check(self, enabled: bool) -> None:
        with guarded(self, "_guard"):
            self.quick_theme_sync.set_active(bool(enabled))

    def _save_local_rating(self) -> None:
        if not self.current_item or getattr(self.owner, "busy", False):
            return
        rating = self.local_rating_combo.get_active_id() or "everyone"
        path = self.current_item["path"]
        self.owner.busy = True
        self.owner.availability()

        def done(ratings_map):
            if not widget_alive(self, self.owner.panel):
                return
            self.owner.busy = False
            prefs = getattr(self.owner, "preferences", None)
            if prefs is not None:
                prefs.ratings = ratings_map
                if self.current_item:
                    prefs.update_rating(self.current_item)
            self._update_compat_info(self.current_item)
            self.owner.availability()
            self.owner.filter_changed()
            self.owner.notice.set_text(tr("Local wallpaper rating saved.", "本地壁纸分级标记已保存。"))

        self.owner.panel.work(lambda: backend.set_ratings([path], rating), done, self.owner.failed, commit=True)

    def _update_compat_info(self, item: dict | None) -> None:
        if not item:
            self.compat_backend_lbl.set_text(tr("No wallpaper selected.", "未选中壁纸。"))
            self.compat_audio_lbl.set_text("")
            self.compat_notices_lbl.set_text("")
            self.compat_rating_lbl.set_text(tr("Select a wallpaper to view rating.", "选择壁纸查看分级来源。"))
            self.local_rating_row.set_no_show_all(True)
            self.local_rating_row.hide()
            return
        catalog = getattr(self.owner, "catalog", None) or {}
        caps = catalog.get("backends") or {}
        kind = item.get("type", "image")
        renderer = wallpaper_options.backend_name(item, "live")
        ready = True if kind == "image" else bool(caps.get(renderer))
        status_txt = tr("Ready", "已就绪") if ready else tr("Missing backend", "缺少后端")
        extra = ""
        if kind == "web":
            cef_ok = backend.CEF_LIBRARY.is_file()
            extra = tr(" (CEF ready)", "（CEF 已就绪）") if cef_ok else tr(" (CEF optional)", "（CEF 未检测）")
        self.compat_backend_lbl.set_text(
            tr(f"Renderer: {renderer} — {status_txt}{extra}",
               f"渲染后端：{renderer} — {status_txt}{extra}")
        )
        reactive = is_audio_reactive(item)
        self.compat_audio_lbl.set_text(
            tr("Audio: Audio-responsive tags detected", "音频特性：检测到音频响应标签")
            if reactive else tr("Audio: Standard playback channel", "音频特性：标准壁纸音轨通道")
        )
        prefs = getattr(self.owner, "preferences", None)
        if prefs is not None:
            self.compat_notices_lbl.set_text(prefs.capabilities.get_text())
            self.compat_rating_lbl.set_text(prefs.rating_summary.get_text())
            r_info = wallpaper_options.rating_info(
                {"ratings": prefs.ratings, "rating_filter": prefs.filters}, item["path"], item=item,
            )
            is_local = r_info.get("source") != "project"
            if is_local:
                with guarded(self, "_guard"):
                    cur_r = r_info.get("rating", "everyone")
                    self.local_rating_combo.set_active_id(cur_r if cur_r in wallpaper_options.RATINGS else "everyone")
                self.local_rating_row.set_no_show_all(False)
                self.local_rating_row.show_all()
            else:
                self.local_rating_row.set_no_show_all(True)
                self.local_rating_row.hide()
        else:
            self.compat_notices_lbl.set_text("")
            self.local_rating_row.hide()

    @staticmethod
    def _add_slider_row(parent, label_txt: str, lo: float, hi: float, step: float, default: float, *, digits: int = 0) -> Gtk.Scale:
        row = pack(parent, Gtk.Box(spacing=6))
        lbl = pack(row, Gtk.Label(label=label_txt, xalign=0))
        lbl.set_size_request(72, -1)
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
        with guarded(self, "_guard"):
            self.preset_combo.remove_all()
            self.preset_combo.append("__default__", tr("Default", "默认属性"))
            self.preset_combo.set_active_id("__default__")
            self.align_combo.set_active_id("")
            self.scene_search.set_text("")
        self.save_preset_btn.set_sensitive(False)
        self.del_preset_btn.set_sensitive(False)
        self.reset_all_props_btn.set_sensitive(False)
        self.align_combo.set_sensitive(False)
        self.video_card.set_no_show_all(True)
        self.video_card.hide()
        self.scene_props_box.set_no_show_all(True)
        self.scene_props_box.hide()
        self.render_tags([], "")
        self._update_compat_info(None)

    def load_for_item(self, item: dict | None, *, settings: dict | None = None) -> None:
        if not item:
            self.clear()
            return
        self.current_item = item
        st = settings if settings is not None else backend.load_settings()
        path = item["path"]
        wp_props = (st.get("wallpaper_properties") or {}).get(path) or dict(wallpaper_options.WALLPAPER_PROPS_DEFAULT)
        preset_map = (st.get("presets") or {}).get(path) or {}
        if st.get("engine"):
            self.sync_engine_widgets(st["engine"])

        with guarded(self, "_guard"):
            self._populate_presets_locked(preset_map)
            self.align_combo.set_active_id(wp_props.get("alignment") or "")
            self.align_combo.set_sensitive(True)
            self.save_preset_btn.set_sensitive(True)
            self.reset_all_props_btn.set_sensitive(True)
            self.scene_search.set_text("")

            if item.get("type") == "video":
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

        self.render_tags(item.get("tags") or [], "")
        self._update_compat_info(item)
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
        has_any = bool(tags or description)
        self.tags_section.set_no_show_all(not has_any)
        self.tags_section.set_visible(has_any)

    # ------------------------------------------------------------------
    # Dynamic Scene / Web Properties + Search + Live Condition Visibility
    # ------------------------------------------------------------------
    def _load_scene_properties(self, item: dict, *, saved_map: dict) -> None:
        self.props_serial += 1
        serial = self.props_serial
        for child in self.scene_props_list.get_children():
            child.destroy()
        self._scene_widgets.clear()
        self._scene_rows.clear()
        self._scene_row_meta.clear()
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
        self._scene_row_meta.clear()
        if not props:
            self.scene_props_box.set_no_show_all(True)
            self.scene_props_box.hide()
            return

        editable_count = 0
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
                hdr.set_max_width_chars(32)
                style(hdr, "wp-prop-group")
                pack(self.scene_props_list, hdr)
                self._scene_rows.append((cond, hdr))
                self._scene_row_meta.append((True, f"{clean_heading} {key}".casefold()))
                continue

            editable_count += 1
            cur = saved_map.get(key, prop.get("value", ""))
            row = pack(self.scene_props_list, Gtk.Box(spacing=6))
            lbl = pack(row, Gtk.Label(label=label_txt, xalign=0), True)
            lbl.set_ellipsize(Pango.EllipsizeMode.END)
            lbl.set_max_width_chars(16)
            lbl.set_tooltip_text(label_txt)

            if kind == "boolean":
                sw_w = pack(row, Gtk.Switch())
                sw_w.set_valign(Gtk.Align.CENTER)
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
                sc.set_size_request(116, -1)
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
                ent.set_width_chars(9)
                ent.set_text(str(cur))
                pick = pack(row, button("…", lambda e=ent: self._pick_texture_file(e)))
                style(pick, "small-button")
                self._scene_widgets[key] = ("text", ent)
            else:
                ent = pack(row, Gtk.Entry())
                ent.set_width_chars(11)
                ent.set_text(str(cur))
                ent.connect("changed", lambda *_: self._refresh_conditions())
                self._scene_widgets[key] = ("text", ent)

            self._scene_rows.append((cond, row))
            self._scene_row_meta.append((False, f"{label_txt} {key}".casefold()))

        self.scene_props_title.set_text(
            tr(f"SCENE PROPERTIES ({editable_count})", f"场景属性 ({editable_count})")
        )
        show_search = editable_count > _PROP_SEARCH_THRESHOLD
        self.scene_search.set_no_show_all(not show_search)
        self.scene_search.set_visible(show_search)
        self.scene_props_box.set_no_show_all(False)
        self.scene_props_box.show_all()
        if not show_search:
            self.scene_search.hide()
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
        needle = self.scene_search.get_text().strip().casefold()
        for idx, (cond, widget) in enumerate(self._scene_rows):
            vis = eval_property_condition(cond, vals) if cond else True
            if vis and needle and idx < len(self._scene_row_meta):
                is_heading, hay = self._scene_row_meta[idx]
                if not is_heading and needle not in hay:
                    vis = False
                elif is_heading:
                    vis = False
            widget.set_no_show_all(not vis)
            widget.set_visible(vis)

    # ------------------------------------------------------------------
    # Save / Reset Properties & Presets Actions
    # ------------------------------------------------------------------
    def _reset_current_defaults(self) -> None:
        if not self.current_item or self.owner.busy:
            return
        kind = self.current_item.get("type")
        if kind in ("scene", "web") and self._scene_widgets:
            self.reset_scene_properties()
        elif kind == "video":
            with guarded(self, "_guard"):
                self.align_combo.set_active_id("")
            self._reset_video_props()
        else:
            with guarded(self, "_guard"):
                self.align_combo.set_active_id("")
            self.save_video_properties(quiet_msg=tr("Alignment reset to default.", "已重置为默认对齐方式。"))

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
        with guarded(self, "_guard"):
            self.vid_speed.set_value(1.0)
            self.vid_brightness.set_value(0)
            self.vid_contrast.set_value(0)
            self.vid_saturation.set_value(0)
            self.vid_hue.set_value(0)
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
            if hasattr(self.owner, "_preset_paths") and wp_presets:
                self.owner._preset_paths.add(target)
            self.owner.availability()
            if self.current_item and self.current_item.get("path") == target:
                with guarded(self, "_guard"):
                    self._populate_presets_locked(wp_presets, active=name)
            refresh_counts = getattr(self.owner, "_refresh_sidebar_counts", None)
            if callable(refresh_counts):
                refresh_counts()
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
                    self.audio_vol_lbl.set_text(f"{int(round(self.audio_volume.get_value()))}%")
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
            if hasattr(self.owner, "_preset_paths") and not wp_presets:
                self.owner._preset_paths.discard(target)
            self.owner.availability()
            if self.current_item and self.current_item.get("path") == target:
                with guarded(self, "_guard"):
                    self._populate_presets_locked(wp_presets, active="__default__")
            refresh_counts = getattr(self.owner, "_refresh_sidebar_counts", None)
            if callable(refresh_counts):
                refresh_counts()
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
                if hasattr(self.owner, "_preset_paths"):
                    self.owner._preset_paths = set((backend.load_settings().get("presets") or {}).keys())
                if self.current_item:
                    self.load_for_item(self.current_item)
                refresh_counts = getattr(self.owner, "_refresh_sidebar_counts", None)
                if callable(refresh_counts):
                    refresh_counts()
                self.owner.notice.set_text(tr(f"Imported {n} Windows presets!", f"成功从 Windows 配置导入 {n} 项壁纸预设！"))
            else:
                self.owner.notice.set_text(
                    tr("No matching Windows Wallpaper Engine config.json presets found.",
                       "未在 Steam 目录找到匹配的 Windows 预设配置。")
                )

        self.owner.panel.work(backend.import_windows_presets, done, self.owner.failed, commit=True)
