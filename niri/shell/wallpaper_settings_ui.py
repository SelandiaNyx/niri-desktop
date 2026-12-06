#!/usr/bin/env python3
"""1:1 Wallpaper Engine Settings (Performance / General / Plugins & Compat / About) & Multi-Monitor UI."""
from __future__ import annotations

import json
import logging
import shutil
import subprocess

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk, Pango

from _panel_runtime import (
    AsyncGate,
    clear_container,
    guarded,
    reload_app_theme,
    set_widgets_sensitive,
    transient_window,
    widget_alive,
)
from control_widgets import pack, style
import engine_compatibility
from i18n import tr
import steam_workshop as sw
from system_controls import button, text
import wallpaper as backend
import wallpaper_options

_LOG = logging.getLogger(__name__)


class WallpaperSettingsView(Gtk.Box):
    """Wallpaper Engine Settings page (Performance / General / Plugins & Compat / About — Linux-native)."""

    def __init__(self, owner):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self.owner = owner
        self._guard = False

        tabs = pack(self, Gtk.Box(spacing=4))
        style(tabs, "omni-segmented")
        self.tab_btns: dict[str, Gtk.ToggleButton] = {}
        self.stack = Gtk.Stack()
        self.stack.set_vhomogeneous(False)
        self.stack.set_hhomogeneous(False)
        self.stack.set_transition_type(Gtk.StackTransitionType.CROSSFADE)
        self.stack.set_transition_duration(90)

        for key, label_txt in (
            ("performance", tr("Performance", "性能")),
            ("general", tr("General", "常规")),
            ("compat", tr("Plugins & Compat", "插件与兼容")),
            ("about", tr("About", "关于")),
        ):
            tb = pack(tabs, Gtk.ToggleButton(label=label_txt))
            tb.connect("clicked", lambda _b, k=key: self.set_tab(k))
            self.tab_btns[key] = tb

        settings = backend.load_settings()
        self.stack.add_named(self._wrap_scroll(self._build_performance(settings)), "performance")
        self.stack.add_named(self._wrap_scroll(self._build_general(settings)), "general")
        self.stack.add_named(self._wrap_scroll(self._build_compat(settings)), "compat")
        self.stack.add_named(self._wrap_scroll(self._build_about()), "about")
        pack(self, self.stack, True)
        self.set_tab("performance")

    @staticmethod
    def _wrap_scroll(child: Gtk.Widget) -> Gtk.ScrolledWindow:
        sc = Gtk.ScrolledWindow()
        sc.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        sc.set_shadow_type(Gtk.ShadowType.NONE)
        sc.set_propagate_natural_width(False)
        sc.set_propagate_natural_height(False)
        sc.set_min_content_height(80)
        sc.set_vexpand(True)
        sc.add(child)
        return sc

    def set_tab(self, key: str) -> None:
        if self._guard:
            return
        with guarded(self, "_guard"):
            for k, btn in self.tab_btns.items():
                btn.set_active(k == key)
                ctx = btn.get_style_context()
                (ctx.add_class if k == key else ctx.remove_class)("active")
            self.stack.set_visible_child_name(key)

    def _row(self, parent, title: str, widget: Gtk.Widget, hint: str = "") -> None:
        r = pack(parent, Gtk.Box(spacing=12))
        style(r, "data-row")
        left = pack(r, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2), True)
        lbl = pack(left, Gtk.Label(label=title, xalign=0))
        style(lbl, "wp-card-title")
        if hint:
            h = pack(left, Gtk.Label(label=hint, xalign=0))
            h.set_line_wrap(True)
            style(h, "hint")
        widget.set_valign(Gtk.Align.CENTER)
        pack(r, widget)

    def _build_performance(self, settings: dict) -> Gtk.Box:
        eng = settings.get("engine") or wallpaper_options.ENGINE
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        card = pack(page, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8))
        style(card, "card")
        pack(card, text(tr("PLAYBACK & RENDERING PERFORMANCE", "播放与渲染性能"), "section-title"))

        self.layer_combo = Gtk.ComboBoxText()
        for val, label_txt in (
            ("bottom", tr("Interactive / X-Ray mode (bottom layer)", "交互与透视模式（推荐 · 支持鼠标视差）")),
            ("background", tr("Overview backdrop mode (background layer)", "概览背景模式（嵌入工作区概览背景）")),
        ):
            self.layer_combo.append(val, label_txt)
        self.layer_combo.set_active_id(str(eng.get("layer", "bottom")))
        self._row(
            card,
            tr("Niri Wayland render layer", "Niri 场景壁纸渲染层（透视与视差）"),
            self.layer_combo,
            tr("Niri blocks pointer input on 'background' backdrop layers; 'bottom' restores X-Ray & mouse parallax on empty desktop areas.",
               "Niri 规范会拦截概览背景层的鼠标事件；选择「交互与透视模式」即可在桌面空白处触发透视与深度视差。"),
        )

        self.fps_combo = Gtk.ComboBoxText()
        for fps in wallpaper_options.ENGINE_FPS:
            self.fps_combo.append(str(fps), f"{fps} FPS")
        self.fps_combo.set_active_id(str(eng.get("fps", 60)))
        self._row(card, tr("Scene target FPS", "场景渲染目标帧率"), self.fps_combo,
                  tr("Controls linux-wallpaperengine frame cap (60 FPS recommended on 4K).", "控制场景壁纸渲染帧率上限（4K 推荐 60 FPS）。"))

        self.speed_scale = Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, 0.25, 2.0, 0.05)
        self.speed_scale.set_size_request(180, -1)
        self.speed_scale.set_digits(2)
        self.speed_scale.set_value(float(eng.get("speed", 1.0)))
        self._row(card, tr("Video playback speed", "视频壁纸倍速"), self.speed_scale,
                  tr("Applies to mpvpaper live video wallpapers (0.25x – 2.00x).", "适用于 mpvpaper 视频壁纸（0.25x – 2.00x）。"))

        self.hwdec_combo = Gtk.ComboBoxText()
        for val, label_txt in (
            ("auto", tr("Auto (VA-API / Hardware)", "自动硬件解码（推荐）")),
            ("vaapi", tr("Force VA-API", "强制 VA-API 硬件解码")),
            ("no", tr("Software CPU decode", "纯软件解码")),
        ):
            self.hwdec_combo.append(val, label_txt)
        self.hwdec_combo.set_active_id(str(eng.get("hwdec", "auto")))
        self._row(card, tr("Hardware video decoding", "视频硬件解码"), self.hwdec_combo)

        self.pause_fs = Gtk.Switch()
        self.pause_fs.set_active(bool(eng.get("pause_fullscreen", True)))
        self._row(card, tr("Pause when fullscreen app is active", "全屏应用（游戏/视频）时自动暂停壁纸"), self.pause_fs)

        self.mouse_sw = Gtk.Switch()
        self.mouse_sw.set_active(bool(eng.get("mouse", True)))
        self._row(card, tr("Enable mouse interaction", "启用场景壁纸鼠标交互"), self.mouse_sw)

        self.parallax_sw = Gtk.Switch()
        self.parallax_sw.set_active(bool(eng.get("parallax", True)))
        self._row(card, tr("Enable camera parallax", "启用视角视差移动效果"), self.parallax_sw)

        self.particles_sw = Gtk.Switch()
        self.particles_sw.set_active(bool(eng.get("particles", True)))
        self._row(card, tr("Enable particle effects", "启用场景粒子特效"), self.particles_sw)

        self.auto_mute_sw = Gtk.Switch()
        self.auto_mute_sw.set_active(bool(eng.get("auto_mute", False)))
        self._row(card, tr("Auto-mute when other apps play audio", "其他应用发声时自动静音场景壁纸"), self.auto_mute_sw)

        self.game_mute_sw = Gtk.Switch()
        self.game_mute_sw.set_active(True)
        self.game_mute_sw.set_state(True)
        self.game_mute_sw.set_sensitive(False)
        self.game_mute_sw.connect("state-set", self._toggle_game_mute)
        self._row(
            card,
            tr("Auto-mute wallpaper on foreground game window", "切到前台游戏窗口时自动静音壁纸"),
            self.game_mute_sw,
            tr("Applies immediately to both video and scene wallpapers; synced with Performance › Auto-switch policy.",
               "立即生效，同时作用于视频与场景壁纸；与「性能与调优」页面中的同名策略保持同步。"),
        )
        self._refresh_game_mute()
        page.connect("map", lambda *_a: self._refresh_game_mute())

        save_btn = pack(card, button(tr("Apply performance settings", "保存并应用性能设置"), self._save_performance))
        style(save_btn, "accent-button")
        return page

    def sync_engine_widgets(self, cfg: dict) -> None:
        with guarded(self, "_guard"):
            if cfg.get("layer"):
                self.layer_combo.set_active_id(str(cfg["layer"]))
            if cfg.get("fps") is not None:
                self.fps_combo.set_active_id(str(cfg["fps"]))
            if cfg.get("speed") is not None:
                self.speed_scale.set_value(float(cfg["speed"]))
            if cfg.get("hwdec"):
                self.hwdec_combo.set_active_id(str(cfg["hwdec"]))
            for key, sw_w in (
                ("pause_fullscreen", self.pause_fs),
                ("mouse", self.mouse_sw),
                ("parallax", self.parallax_sw),
                ("particles", self.particles_sw),
                ("auto_mute", self.auto_mute_sw),
            ):
                if key in cfg:
                    sw_w.set_active(bool(cfg[key]))

    def sync_theme_switch(self, enabled: bool) -> None:
        with guarded(self, "_guard"):
            self.theme_sync_sw.set_active(bool(enabled))
            self.theme_sync_sw.set_state(bool(enabled))

    def _save_performance(self) -> None:
        cfg = {
            "layer": self.layer_combo.get_active_id() or "bottom",
            "fps": int(self.fps_combo.get_active_id() or "60"),
            "speed": round(float(self.speed_scale.get_value()), 2),
            "hwdec": self.hwdec_combo.get_active_id() or "auto",
            "pause_fullscreen": self.pause_fs.get_active(),
            "mouse": self.mouse_sw.get_active(),
            "parallax": self.parallax_sw.get_active(),
            "particles": self.particles_sw.get_active(),
            "auto_mute": self.auto_mute_sw.get_active(),
        }
        self.owner.apply_engine_config(cfg)

    def _build_general(self, settings: dict) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        card = pack(page, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8))
        style(card, "card")
        pack(card, text(tr("GENERAL & DESKTOP INTEGRATION", "常规与 Niri 桌面联动"), "section-title"))

        # Autostart systemd unit (probed asynchronously)
        self.autostart_sw = Gtk.Switch()
        self.autostart_sw.set_active(True)
        self.autostart_sw.set_state(True)
        self.autostart_sw.set_sensitive(False)
        self.autostart_sw.connect("state-set", self._toggle_autostart)
        self._row(card, tr("Start automatically with Niri", "随 Niri 会话开机自动启动壁纸引擎"), self.autostart_sw)

        def _probe_autostart() -> bool:
            if not shutil.which("systemctl"):
                return True
            try:
                res = subprocess.run(
                    ["systemctl", "--user", "is-enabled", "selandia-niri@wallpaper.service"],
                    capture_output=True, text=True, timeout=2,
                )
                return res.returncode == 0
            except (OSError, subprocess.SubprocessError):
                return True

        def _apply_autostart(enabled: bool) -> None:
            if not widget_alive(self.autostart_sw, self.owner.panel):
                return
            with guarded(self, "_guard"):
                self.autostart_sw.set_active(bool(enabled))
                self.autostart_sw.set_state(bool(enabled))
            self.autostart_sw.set_sensitive(True)

        self.owner.panel.work(_probe_autostart, _apply_autostart, lambda _e: set_widgets_sensitive((self.autostart_sw,), True))

        # Theme color sync
        self.theme_sync_sw = Gtk.Switch()
        try:
            import appearance
            wp_sync = bool(appearance.load_settings().get("wallpaper_colors", False))
            self.theme_sync_sw.set_active(wp_sync)
            self.theme_sync_sw.set_state(wp_sync)
        except (ImportError, OSError, ValueError) as exc:
            _LOG.debug("Could not read appearance wallpaper_colors flag: %s", exc)
        self.theme_sync_sw.connect("state-set", self._toggle_theme_sync)
        self._row(
            card,
            tr("Sync wallpaper dominant color to Niri theme", "自动提取壁纸主色同步到 Niri 桌面主题"),
            self.theme_sync_sw,
            tr("Linux replacement for Wallpaper Engine's Windows accent color sync.",
               "对应原版调整系统主题色功能，自动驱动顶栏与控制中心配色。"),
        )

        # Steam Community Account row (keeps Steam auth in Settings & Workshop instead of Installed header)
        steam_row = Gtk.Box(spacing=6)
        self.steam_status_lbl = pack(steam_row, Gtk.Label(label=tr("Not signed in", "未登录")))
        style(self.steam_status_lbl, "hint")
        self.steam_login_mirror_btn = pack(
            steam_row,
            button(tr("Sign in Steam", "登录 Steam"), lambda: self.owner.on_steam_auth_clicked()),
        )
        style(self.steam_login_mirror_btn, "wp-steam-btn")
        self.steam_logout_mirror_btn = pack(
            steam_row,
            button(tr("Sign out", "退出登录"), lambda: self.owner.on_steam_signout()),
        )
        style(self.steam_logout_mirror_btn, "small-button")
        self.steam_logout_mirror_btn.set_no_show_all(True)
        self.steam_logout_mirror_btn.hide()
        self._row(
            card,
            tr("Steam Workshop account", "Steam 创意工坊账号"),
            steam_row,
            tr("Used to subscribe/unsubscribe, view mature items, and post Workshop comments.",
               "用于订阅与退订壁纸、浏览完整年龄分级内容及发表创意工坊评论。"),
        )

        self._general_card = card

        # Custom folders
        folders_card = pack(page, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8))
        style(folders_card, "card")
        f_head = pack(folders_card, Gtk.Box(spacing=8))
        pack(f_head, text(tr("LOCAL WALLPAPER FOLDERS", "本地自定义扫描目录"), "section-title"), True)
        add_btn = pack(f_head, button(tr("+ Add folder", "+ 添加目录"), lambda: self.owner.choose(True)))
        style(add_btn, "small-button")
        self.folders_box = pack(folders_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4))
        self._render_folders(settings.get("roots") or [])
        return page

    def update_steam_status(self, *, authenticated: bool, label: str) -> None:
        self.steam_status_lbl.set_text(label)
        self.steam_login_mirror_btn.set_label(tr("Switch account", "切换账号") if authenticated else tr("Sign in Steam", "登录 Steam"))
        ctx = self.steam_login_mirror_btn.get_style_context()
        (ctx.add_class if authenticated else ctx.remove_class)("connected")
        self.steam_logout_mirror_btn.set_no_show_all(not authenticated)
        self.steam_logout_mirror_btn.set_visible(authenticated)

    def _build_compat(self, settings: dict) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        card = pack(page, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8))
        style(card, "card")
        pack(card, text(tr("PLUGINS & RENDERER BACKENDS", "插件与渲染后端"), "section-title"))

        assets_row = Gtk.Box(spacing=6)
        self.assets_entry = pack(assets_row, Gtk.Entry(), True)
        self.assets_entry.set_width_chars(28)
        self.assets_entry.set_text(settings.get("assets") or backend.find_assets(settings))
        browse_btn = pack(assets_row, button(tr("Browse…", "浏览…"), self._pick_assets))
        style(browse_btn, "small-button")
        self._row(card, tr("Wallpaper Engine assets directory", "Wallpaper Engine assets 资源目录"), assets_row)

        for cmd, desc in (
            ("mpvpaper", tr("Hardware-accelerated video wallpapers (mpv + Wayland layer-shell)", "视频壁纸硬件加速渲染引擎")),
            ("linux-wallpaperengine", tr("Interactive Scene & Web wallpapers (OpenGL + shaders + particles)", "互动场景与网页壁纸渲染引擎")),
            ("swaybg", tr("Static image wallpaper renderer with crossfade", "静态图片壁纸与渐变过渡后端")),
            ("ffmpeg", tr("Automatic thumbnail extraction for raw videos", "本地视频封面自动提取")),
        ):
            ok = bool(shutil.which(cmd))
            badge = Gtk.Label(label=tr("READY", "已就绪") if ok else tr("MISSING", "未安装"))
            style(badge, "status-badge")
            style(badge, "ok" if ok else "warn")
            self._row(card, cmd, badge, desc)

        cef_ok = backend.CEF_LIBRARY.is_file()
        cef_badge = Gtk.Label(label=tr("READY", "已就绪") if cef_ok else tr("OPTIONAL", "可选未装"))
        style(cef_badge, "status-badge")
        style(cef_badge, "ok" if cef_ok else "warn")
        self._row(
            card,
            "CEF (libcef.so)",
            cef_badge,
            tr("Chromium Embedded Framework plugin for interactive HTML/Web wallpapers.",
               "网页壁纸所需的 Chromium 内嵌渲染插件。"),
        )

        compat_dir = engine_compatibility.compatible_directory()
        compat_lbl = Gtk.Label(label=str(compat_dir) if compat_dir else tr("Standard runtime", "标准运行环境"))
        compat_lbl.set_ellipsize(Pango.EllipsizeMode.MIDDLE)
        compat_lbl.set_max_width_chars(28)
        style(compat_lbl, "hint")
        self._row(
            card,
            tr("Compatibility runtime layer", "Linux 兼容运行层"),
            compat_lbl,
            tr("Automatic shader/library compatibility shim for linux-wallpaperengine.",
               "为 linux-wallpaperengine 提供自动运行库兼容适配。"),
        )

        win_card = pack(page, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8))
        style(win_card, "card")
        pack(win_card, text(tr("WINDOWS MIGRATION", "Windows 配置迁移"), "section-title"))
        imp_btn = button(tr("Import Windows config.json presets", "导入 Windows 预设配置"), self._import_win_presets)
        style(imp_btn, "small-button")
        self._row(
            win_card,
            tr("Import saved wallpaper presets", "从 Windows 版导入已保存预设"),
            imp_btn,
            tr("Reads Steam library Wallpaper Engine config.json without modifying Windows files.",
               "只读扫描 Steam 库中的 config.json，自动导入单张壁纸的对齐、颜色与场景属性预设。"),
        )
        return page

    def _import_win_presets(self) -> None:
        insp = getattr(self.owner, "inspector_panel", None)
        if insp is not None:
            insp.on_import_windows()

    def attach_transition_controls(self, prefs) -> None:
        """Host global default alignment & static-wallpaper fade transition inside Settings -> General."""
        if getattr(self, "_transition_attached", False):
            return
        self._transition_attached = True
        row = Gtk.Box(spacing=6)
        pack(row, prefs.display)
        pack(row, prefs.transition)
        pack(row, prefs.duration)
        save_btn = pack(row, button(tr("Apply", "应用"), prefs.save_display))
        style(save_btn, "small-button")
        self._row(
            self._general_card,
            tr("Global default alignment & static transition", "全局默认对齐方式与静态过渡时长（秒）"),
            row,
            tr("Individual wallpapers can override alignment in the right Inspector; fade applies between static images.",
               "单张壁纸可在右侧属性栏独立覆盖对齐方式；淡入淡出仅作用于静态壁纸之间。"),
        )

    def refresh_folders(self) -> None:
        self._render_folders(backend.load_settings().get("roots") or [])

    def _render_folders(self, roots: list[str]) -> None:
        clear_container(self.folders_box)
        if not roots:
            pack(
                self.folders_box,
                text(tr("Steam Workshop libraries are detected automatically. Add extra local folders if needed.",
                        "已自动扫描所有 Steam 库创意工坊；如需额外本地图片或视频目录可在此添加。"), "hint"),
            )
        else:
            for r in roots:
                row = pack(self.folders_box, Gtk.Box(spacing=6))
                lbl = pack(row, Gtk.Label(label=r, xalign=0), True)
                lbl.set_ellipsize(Pango.EllipsizeMode.MIDDLE)
                rm = Gtk.Button(label=tr("Remove", "移除"))
                rm.connect("clicked", lambda b, p=r: self._remove_root(p, b))
                pack(row, rm)
                style(rm, "small-button")
        self.folders_box.show_all()

    def _remove_root(self, path: str, btn: Gtk.Widget | None = None) -> None:
        set_widgets_sensitive((btn,), False)

        def work():
            with backend.settings_lock():
                cur = backend.load_settings()
                cur["roots"] = [r for r in cur.get("roots", []) if r != path]
                backend.save_settings(cur)
                return cur["roots"]

        def failed(err):
            set_widgets_sensitive((btn,), True)
            self.owner.failed(err)

        self.owner.panel.work(
            work,
            lambda roots: (self._render_folders(roots), self.owner.refresh()) if widget_alive(self, self.owner.panel) else None,
            failed,
            commit=True,
        )

    def _pick_assets(self) -> None:
        dlg = Gtk.FileChooserDialog(
            title=tr("Select Wallpaper Engine assets directory", "选择 Wallpaper Engine assets 目录"),
            transient_for=transient_window(self.owner.panel),
            action=Gtk.FileChooserAction.SELECT_FOLDER,
        )
        dlg.add_buttons(tr("Cancel", "取消"), Gtk.ResponseType.CANCEL, tr("Select", "选择"), Gtk.ResponseType.OK)
        resp = dlg.run()
        chosen = dlg.get_filename()
        dlg.destroy()
        if resp == Gtk.ResponseType.OK and chosen:
            self.assets_entry.set_text(chosen)
            self.owner.assets.set_text(chosen)

            def save():
                with backend.settings_lock():
                    cur = backend.load_settings()
                    cur["assets"] = str(backend.clean_path(chosen))
                    backend.save_settings(cur)

            self.owner.panel.work(
                save,
                lambda _: self.owner.notice.set_text(tr("Assets path saved.", "资源目录已保存。")),
                self.owner.failed,
                commit=True,
            )

    def _toggle_autostart(self, sw_widget: Gtk.Switch, state: bool) -> bool:
        if self._guard:
            return False
        desired = bool(state)
        verb = "enable" if desired else "disable"
        sw_widget.set_sensitive(False)

        def op():
            res = subprocess.run(
                ["systemctl", "--user", verb, "selandia-niri@wallpaper.service"],
                capture_output=True, text=True, timeout=5,
            )
            if res.returncode != 0:
                detail = (res.stderr or res.stdout or "").strip()[:180]
                raise RuntimeError(detail or tr("Failed to update autostart service.", "更新开机自启服务失败。"))

        def done(_res):
            if not widget_alive(sw_widget, self.owner.panel):
                return
            with guarded(self, "_guard"):
                sw_widget.set_active(desired)
                sw_widget.set_state(desired)
            sw_widget.set_sensitive(True)
            self.owner.notice.set_text(tr("Autostart updated.", "壁纸开机自启已更新。"))

        def failed(err):
            if widget_alive(sw_widget, self.owner.panel):
                with guarded(self, "_guard"):
                    sw_widget.set_active(not desired)
                    sw_widget.set_state(not desired)
                sw_widget.set_sensitive(True)
            self.owner.failed(err)

        self.owner.panel.work(op, done, failed, commit=True)
        return True

    def _toggle_theme_sync(self, sw_widget: Gtk.Switch, state: bool) -> bool:
        if self._guard:
            return False
        desired = bool(state)
        sw_widget.set_sensitive(False)

        def work():
            import appearance
            cur = appearance.load_settings()
            cur["wallpaper_colors"] = desired
            appearance.apply_settings(cur)

        def done(_):
            if not widget_alive(sw_widget, self.owner.panel):
                return
            with guarded(self, "_guard"):
                sw_widget.set_active(desired)
                sw_widget.set_state(desired)
            sw_widget.set_sensitive(True)
            insp = getattr(self.owner, "inspector_panel", None)
            if insp is not None and hasattr(insp, "sync_theme_check"):
                insp.sync_theme_check(desired)
            reload_app_theme(self.owner.panel, logger=_LOG)
            self.owner.notice.set_text(tr("Wallpaper theme color sync updated.", "壁纸取色联动已更新。"))

        def failed(err):
            if widget_alive(sw_widget, self.owner.panel):
                with guarded(self, "_guard"):
                    sw_widget.set_active(not desired)
                    sw_widget.set_state(not desired)
                sw_widget.set_sensitive(True)
            self.owner.failed(err)

        self.owner.panel.work(work, done, failed, commit=True)
        return True

    def _refresh_game_mute(self) -> None:
        sw_widget = getattr(self, "game_mute_sw", None)
        if sw_widget is None or getattr(self, "_game_mute_busy", False):
            return

        def _probe() -> bool:
            import performance_backend
            return bool(performance_backend.read_state().get("gaming_mute_wallpaper", True))

        def _apply(enabled: bool) -> None:
            if getattr(self, "_game_mute_busy", False) or not widget_alive(sw_widget, self.owner.panel):
                return
            with guarded(self, "_guard"):
                sw_widget.set_active(bool(enabled))
                sw_widget.set_state(bool(enabled))
            sw_widget.set_sensitive(True)

        self.owner.panel.work(
            _probe,
            _apply,
            lambda _e: set_widgets_sensitive((sw_widget,), True) if widget_alive(sw_widget, self.owner.panel) else None,
        )

    def _toggle_game_mute(self, sw_widget, state: bool) -> bool:
        if getattr(self, "_guard", False):
            return False
        desired = bool(state)
        self._game_mute_busy = True
        sw_widget.set_sensitive(False)

        def work() -> None:
            import capability_registry
            ok, msg = capability_registry.apply_value("perf.gaming_mute_wallpaper", desired)
            if not ok:
                raise RuntimeError(msg or "Failed to update foreground game mute policy")

        def done(_res) -> None:
            self._game_mute_busy = False
            if not widget_alive(sw_widget, self.owner.panel):
                return
            with guarded(self, "_guard"):
                sw_widget.set_active(desired)
                sw_widget.set_state(desired)
            sw_widget.set_sensitive(True)
            try:
                import omni_ui
                live = getattr(omni_ui, "LIVE", None)
                if live is not None and hasattr(live, "refresh_key"):
                    live.refresh_key("perf.gaming_mute_wallpaper")
            except (ImportError, AttributeError, RuntimeError) as exc:
                _LOG.debug("Could not refresh LIVE perf.gaming_mute_wallpaper: %s", exc)
            self.owner.notice.set_text(
                tr("Foreground game wallpaper auto-mute enabled.", "已开启前台游戏自动静音壁纸。")
                if desired
                else tr("Foreground game wallpaper auto-mute disabled.", "已关闭前台游戏自动静音壁纸。")
            )

        def failed(err) -> None:
            self._game_mute_busy = False
            if widget_alive(sw_widget, self.owner.panel):
                with guarded(self, "_guard"):
                    sw_widget.set_active(not desired)
                    sw_widget.set_state(not desired)
                sw_widget.set_sensitive(True)
            self.owner.failed(err)

        self.owner.panel.work(work, done, failed, commit=True)
        return True

    def _build_about(self) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        card = pack(page, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8))
        style(card, "card")
        pack(card, text(tr("WALLPAPER ENGINE (LINUX NATIVE)", "壁纸引擎（Linux 原生）"), "section-title"))

        self._workshop_lib_lbl = Gtk.Label(label=tr("Scanning…", "扫描中…"))
        self._row(
            card,
            tr("Local Steam Workshop library", "本地 Steam 创意工坊壁纸库"),
            self._workshop_lib_lbl,
            tr("Windows-only options (DirectX, Aero, taskbar coloring, .exe apps, mobile transfer) are excluded.",
               "不包含仅适用于 Windows 的功能（DirectX、任务栏着色、锁屏覆盖、.exe 应用壁纸与手机传输）。"),
        )

        def _done_local(local: dict) -> None:
            if not widget_alive(self._workshop_lib_lbl, self.owner.panel):
                return
            installed = local.get("installed") or {}
            total_size = local.get("total_size") or 0
            self._workshop_lib_lbl.set_text(f"{len(installed)} · {sw.format_size(total_size)}")

        self.owner.panel.work(
            sw.local_workshop_state,
            _done_local,
            lambda _e: self._workshop_lib_lbl.set_text("—") if widget_alive(self._workshop_lib_lbl) else None,
        )

        keys_card = pack(page, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        style(keys_card, "card")
        pack(keys_card, text(tr("KEYBOARD SHORTCUTS", "键盘快捷键"), "section-title"))
        for shortcut, desc in (
            ("← ↑ ↓ →", tr("Move selection in grid or list", "在网格或列表中移动选中项")),
            ("Enter", tr("Apply selected wallpaper", "应用当前选中的壁纸")),
            ("F", tr("Toggle favorite on selected wallpaper", "收藏或取消收藏当前壁纸")),
            ("Space", tr("Pause or resume wallpaper playback", "暂停或恢复壁纸播放")),
            ("/  ·  Ctrl+F", tr("Focus installed library search box", "聚焦已安装壁纸搜索框")),
        ):
            kbd = Gtk.Label(label=shortcut)
            style(kbd, "wp-badge")
            self._row(keys_card, desc, kbd)
        return page


class WallpaperDisplaysView(Gtk.Box):
    """1:1 Wallpaper Engine Multi-Monitor topology selector (Clone / Per-Monitor / Span)."""

    def __init__(self, owner):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self.owner = owner
        self._guard = False
        self._gate = AsyncGate()
        self.outputs: list[dict] = []
        self.selected_output: str = ""
        self.mon_cfg = backend.load_settings().get("monitors") or dict(wallpaper_options.MONITORS)

        head = pack(self, Gtk.Box(spacing=8))
        pack(head, text(tr("CHOOSE DISPLAY · MULTI-MONITOR LAYOUT", "选择显示器 · 多屏壁纸分配"), "section-title"), True)
        back_installed = pack(head, button(tr("Back to Installed", "返回已安装"), lambda: self.owner.set_stage("installed")))
        style(back_installed, "small-button")
        ref_btn = pack(head, button(tr("Refresh displays", "刷新显示器"), self.refresh_outputs))
        style(ref_btn, "small-button")

        inner = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        sc = pack(self, Gtk.ScrolledWindow(), True)
        sc.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        sc.set_shadow_type(Gtk.ShadowType.NONE)
        sc.set_propagate_natural_width(False)
        sc.set_propagate_natural_height(False)
        sc.set_min_content_height(80)
        sc.set_vexpand(True)
        sc.add(inner)

        mode_card = pack(inner, Gtk.Box(spacing=10))
        style(mode_card, "card")
        pack(mode_card, text(tr("Multi-monitor layout mode", "多屏显示布局模式")), True)
        self.layout_combo = pack(mode_card, Gtk.ComboBoxText())
        for key, label_txt in (
            ("clone", tr("Clone single wallpaper across all monitors", "所有显示器克隆相同壁纸")),
            ("per-monitor", tr("Wallpaper per monitor (independent)", "每台显示器独立壁纸")),
            ("span", tr("Stretch single wallpaper across monitors", "跨多台显示器拼接拉伸一张壁纸")),
        ):
            self.layout_combo.append(key, label_txt)
        self.layout_combo.set_active_id(self.mon_cfg.get("layout", "clone"))
        self.layout_combo.connect("changed", self._on_layout_changed)

        self.topology_box = pack(inner, Gtk.Box(spacing=12))
        self.topology_box.set_halign(Gtk.Align.CENTER)
        self.topology_box.set_margin_top(6)
        self.topology_box.set_margin_bottom(6)

        act_card = pack(inner, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8))
        style(act_card, "card")
        self.selected_lbl = pack(
            act_card,
            text(tr("Click a monitor above to assign or clear its dedicated wallpaper.",
                    "点击上方任意显示器卡片，即可将其设为目标屏幕或分配独立壁纸。"), "hint"),
        )
        row = pack(act_card, Gtk.Box(spacing=8))
        self.assign_btn = pack(row, button(tr("Assign currently selected wallpaper", "将当前选中壁纸分配到此屏"), self._assign_selected), True)
        style(self.assign_btn, "accent-button")
        self.clear_btn = pack(row, button(tr("Clear monitor override", "清除此屏独立设置"), self._clear_override))
        style(self.clear_btn, "small-button")
        self.refresh_outputs()

    def _notify_owner(self) -> None:
        cb = getattr(self.owner, "_on_monitors_updated", None)
        if callable(cb):
            cb(self.outputs, self.mon_cfg, self.selected_output)

    def refresh_outputs(self) -> None:
        token = self._gate.next()

        def work():
            mon_cfg = backend.load_settings().get("monitors") or dict(wallpaper_options.MONITORS)
            if not shutil.which("niri"):
                return [], mon_cfg
            try:
                res = subprocess.run(["niri", "msg", "--json", "outputs"], capture_output=True, text=True, timeout=4)
                if res.returncode != 0:
                    return [], mon_cfg
                raw = json.loads(res.stdout)
            except (OSError, subprocess.SubprocessError, json.JSONDecodeError) as exc:
                _LOG.debug("Failed querying Niri outputs: %s", exc)
                return [], mon_cfg
            if not isinstance(raw, dict):
                return [], mon_cfg
            out = []
            for name, info in raw.items():
                if not isinstance(info, dict):
                    continue
                modes = info.get("modes") or []
                idx = info.get("current_mode")
                mode = modes[idx] if isinstance(idx, int) and 0 <= idx < len(modes) else {}
                out.append({
                    "name": name,
                    "make": info.get("make") or "",
                    "model": info.get("model") or "",
                    "width": mode.get("width", 0),
                    "height": mode.get("height", 0),
                    "hz": round((mode.get("refresh_rate") or 0) / 1000.0, 1),
                })
            return out, mon_cfg

        def done(payload):
            if not self._gate.is_current(token) or not widget_alive(self, self.owner.panel):
                return
            outputs, mon_cfg = payload
            self.outputs = outputs
            self.mon_cfg = mon_cfg
            with guarded(self, "_guard"):
                self.layout_combo.set_active_id(mon_cfg.get("layout", "clone"))
            if outputs and self.selected_output not in {o["name"] for o in outputs}:
                self.selected_output = outputs[0]["name"]
            self._render_topology()
            self._notify_owner()

        self.owner.panel.work(work, done, lambda _e: None)

    def assign_path_to_output(self, output_name: str, path: str, mode: str = "live") -> None:
        if not output_name or not path:
            return
        self.selected_output = output_name
        assigns = dict(self.mon_cfg.get("assignments") or {})
        assigns[output_name] = {"path": path, "mode": mode}
        with guarded(self, "_guard"):
            self.layout_combo.set_active_id("per-monitor")
        self._commit({"layout": "per-monitor", "assignments": assigns})

    def set_layout_mode(self, layout: str) -> None:
        if layout not in wallpaper_options.MONITOR_LAYOUTS:
            return
        with guarded(self, "_guard"):
            self.layout_combo.set_active_id(layout)
        if layout != self.mon_cfg.get("layout"):
            self._commit({**self.mon_cfg, "layout": layout})

    def _title_for_path(self, path: str) -> str:
        items = getattr(self.owner, "items", None) or {}
        if path in items:
            return items[path]["item"].get("title") or backend.Path(path).name
        return backend.Path(path).name

    def _render_topology(self) -> None:
        clear_container(self.topology_box)
        assigns = self.mon_cfg.get("assignments") or {}
        if not self.outputs:
            empty = pack(self.topology_box, text(tr("No active Niri displays detected.", "未检测到活动的 Niri 显示器。"), "hint"))
            empty.show()
        for o in self.outputs:
            name = o["name"]
            assigned = assigns.get(name)
            assigned_title = self._title_for_path(assigned["path"]) if assigned else tr("Follows global wallpaper", "跟随全局主壁纸")
            card = Gtk.Button()
            style(card, "wp-monitor-card")
            if name == self.selected_output:
                style(card, "active")
            card.set_size_request(210, 116)
            inner = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
            inner.set_valign(Gtk.Align.CENTER)
            t1 = pack(inner, Gtk.Label(label=f"🖥  {name}", xalign=0.5))
            style(t1, "wp-card-title")
            t2 = pack(inner, Gtk.Label(label=f"{o['width']}×{o['height']} @ {o['hz']:g}Hz", xalign=0.5))
            style(t2, "wp-card-meta")
            t3 = pack(inner, Gtk.Label(label=assigned_title, xalign=0.5))
            t3.set_ellipsize(Pango.EllipsizeMode.END)
            t3.set_max_width_chars(22)
            style(t3, "hint")
            card.add(inner)
            card.connect("clicked", lambda _b, n=name: self._select_output(n))
            pack(self.topology_box, card)
        self.topology_box.show_all()
        self._update_selected_info()

    def _select_output(self, name: str) -> None:
        self.selected_output = name
        self._render_topology()
        self._notify_owner()

    def _update_selected_info(self) -> None:
        if not self.selected_output:
            self.selected_lbl.set_text(tr("No active Niri displays detected.", "未检测到活动的 Niri 显示器。"))
            self.assign_btn.set_sensitive(False)
            self.clear_btn.set_sensitive(False)
            return
        assigns = self.mon_cfg.get("assignments") or {}
        cur = assigns.get(self.selected_output)
        cur_txt = self._title_for_path(cur["path"]) if cur else tr("Global wallpaper", "跟随全局壁纸")
        self.selected_lbl.set_text(
            tr(f"Target display: {self.selected_output} · Assigned: {cur_txt}",
               f"当前目标屏幕：{self.selected_output} · 已分配：{cur_txt}")
        )
        self.assign_btn.set_sensitive(bool(self.owner.selected))
        self.clear_btn.set_sensitive(bool(cur))

    def _commit(self, new_cfg: dict) -> None:
        def done(saved):
            if not widget_alive(self, self.owner.panel):
                return
            self.mon_cfg = saved
            self._render_topology()
            self._notify_owner()
            self.owner.notice.set_text(tr("Display wallpaper layout updated!", "多屏壁纸分配已实时生效！"))

        self.owner.panel.work(lambda: backend.configure_monitors(new_cfg), done, self.owner.failed, commit=True)

    def _on_layout_changed(self, combo) -> None:
        if self._guard:
            return
        layout = combo.get_active_id() or "clone"
        if layout == self.mon_cfg.get("layout"):
            return
        self._commit({**self.mon_cfg, "layout": layout})

    def _assign_selected(self) -> None:
        if not self.selected_output or not self.owner.selected:
            return
        self.assign_path_to_output(self.selected_output, self.owner.selected["path"], "live")

    def _clear_override(self) -> None:
        if not self.selected_output:
            return
        assigns = dict(self.mon_cfg.get("assignments") or {})
        assigns.pop(self.selected_output, None)
        self._commit({**self.mon_cfg, "assignments": assigns})
