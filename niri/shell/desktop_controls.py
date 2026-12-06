"""Input and Desktop/Bar settings pages: Niri keyboard/mouse/touchpad, layout, top bar, island, and animations."""
from __future__ import annotations

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk

from _panel_runtime import clear_container, snapshot_changed, widget_alive
import config_files_backend as cfg_backend
import config_structured
from control_widgets import card_grid, grid_add, pack, setting_row, style, wrap_label
import desktop_settings as backend
from i18n import tr
import kdl_resolver
from omni_ui import (
    LIVE,
    SubtabBar,
    bento_card,
    omni_slider,
    omni_switch,
)
import panel_configs


class SettingsPage(Gtk.Box):
    group = ""

    def __init__(self, panel):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self.panel = panel
        self.fields = {}
        self.busy = False
        self.generation = 0
        self.frozen = {}
        self.settings = dict(backend.DEFAULTS)

        self.notice = self.add(self, panel.compact_label(tr("Loading settings…", "正在读取设置…")))
        self.form = self.add(self, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12))
        self.build()
        row = self.add(self, Gtk.Box(spacing=8))
        self.apply_button = self.add(row, self.button(tr("Apply Niri changes", "应用 Niri 更改"), self.apply), True)
        self.apply_button.get_style_context().add_class("accent-button")
        self.reset_button = self.add(row, self.button(tr("Restore defaults", "恢复默认"), self.reset))
        self.refresh_button = self.add(row, self.button(tr("Reload", "重新读取"), self.refresh))
        self.form.set_sensitive(False)
        self.apply_button.set_sensitive(False)
        self.refresh()

    @staticmethod
    def add(parent, widget, expand=False):
        parent.pack_start(widget, expand, expand, 0)
        return widget

    @staticmethod
    def button(title, callback):
        btn = Gtk.Button(label=title)
        btn.connect("clicked", lambda _: callback())
        return btn

    def card(self, title, parent=None):
        target = self.form if parent is None else parent
        return self.panel.card(target, title)

    def row(self, parent, title):
        r = self.add(parent, Gtk.Box(spacing=16))
        lbl = Gtk.Label(label=title, xalign=0)
        lbl.set_line_wrap(True)
        lbl.set_max_width_chars(34)
        self.add(r, lbl, True)
        return r

    def check(self, parent, key, title):
        switch = Gtk.Switch()
        switch.set_valign(Gtk.Align.CENTER)
        self.add(self.row(parent, title), switch)
        self.fields[key] = switch

    def number(self, parent, key, title, step=1):
        low, high = backend.RANGES[key]
        spin = Gtk.SpinButton.new_with_range(low, high, step)
        spin.set_digits(2 if step < 1 else 0)
        spin.set_width_chars(6)
        self.add(self.row(parent, title), spin)
        self.fields[key] = spin

    def entry(self, parent, key, title, placeholder=""):
        self.add(parent, Gtk.Label(label=title, xalign=0))
        ent = Gtk.Entry()
        ent.set_placeholder_text(placeholder)
        ent.set_max_length(240)
        self.add(parent, ent)
        self.fields[key] = ent

    def choice(self, parent, key, title, choices):
        combo = Gtk.ComboBoxText()
        for value, name in choices:
            combo.append(value, name)
        self.add(self.row(parent, title), combo)
        self.fields[key] = combo

    def populate(self, state):
        self.settings = dict(state.get("settings") or {})
        for key, field in self.fields.items():
            value = self.settings.get(key, backend.DEFAULTS.get(key))
            if isinstance(field, Gtk.Switch):
                field.set_active(value)
            elif isinstance(field, Gtk.SpinButton):
                field.set_value(value)
            elif isinstance(field, Gtk.ComboBoxText):
                field.set_active_id(value)
            else:
                field.set_text(value)
        self.form.set_sensitive(True)
        self.apply_button.set_sensitive(True)
        if self.group == "desktop":
            focus = self.fields["focus_follows_mouse"]
            focus.set_sensitive(not state.get("focus_from_source", False))
            focus.set_tooltip_text(
                tr("Enabled in the original input config. Remove its focus-follows-mouse rule there before disabling it here; Niri cannot unset it from an include.",
                   "原输入配置启用了焦点跟随鼠标。请先在原文件移除 focus-follows-mouse；Niri 无法通过后续引用取消它。")
                if state.get("focus_from_source") else None
            )
        if self.group == "input" and state.get("custom_keymap"):
            self.notice.set_text(tr("A custom XKB file controls your keyboard; remove its file setting before applying this page.",
                                    "键盘由自定义 XKB 文件控制，应用此页前请先移除 file 配置。"))
            self.apply_button.set_sensitive(False)
        else:
            self.notice.set_text(tr("Niri config changes apply when you click Apply Niri changes.",
                                    "点击「应用 Niri 更改」即写入配置并实时生效。"))

    def refresh(self):
        if self.busy:
            return
        self.busy = True
        self.generation += 1
        generation = self.generation
        self.frozen = {widget: widget.get_sensitive() for widget in self.frozen_widgets()}
        for widget in self.frozen:
            widget.set_sensitive(False)
        self.notice.set_text(tr("Reloading settings…", "正在重新读取设置…"))

        def done(state):
            if generation != self.generation or not widget_alive(self, self.panel):
                return
            self.busy = False
            self.frozen = {}
            self.refresh_button.set_sensitive(True)
            self.reset_button.set_sensitive(True)
            self.populate(state)

        def failed(error):
            if generation != self.generation or not widget_alive(self, self.panel):
                return
            self.busy = False
            self.restore_frozen()
            self.notice.set_text(str(error))

        reader = getattr(self, "_read_state_payload", backend.read_state)
        self.panel.work(reader, done, failed)

    def _read_state_payload(self):
        return backend.read_state()

    def frozen_widgets(self):
        return (self.form, self.apply_button, self.reset_button, self.refresh_button)

    def restore_frozen(self):
        for widget, sensitive in self.frozen.items():
            widget.set_sensitive(sensitive)
        self.frozen = {}

    def draft(self):
        values = {}
        for key, field in self.fields.items():
            if isinstance(field, Gtk.Switch):
                value = field.get_active()
            elif isinstance(field, Gtk.SpinButton):
                value = field.get_value_as_int() if isinstance(backend.DEFAULTS[key], int) else field.get_value()
            elif isinstance(field, Gtk.ComboBoxText):
                value = field.get_active_id()
            else:
                value = field.get_text().strip()
            values[key] = value
        return backend.validate_settings(self.group, values)

    def apply(self):
        if self.busy:
            return
        try:
            values = self.draft()
        except ValueError as error:
            self.notice.set_text(str(error))
            return
        self.commit(lambda: backend.apply_settings(self.group, values))

    def reset(self):
        if not self.busy:
            self.commit(lambda: backend.restore_defaults(self.group))

    def commit(self, task):
        self.busy = True
        self.generation += 1
        self.form.set_sensitive(False)
        self.apply_button.set_sensitive(False)
        self.reset_button.set_sensitive(False)
        self.refresh_button.set_sensitive(False)
        self.notice.set_text(tr("Validating and applying…", "正在校验并应用…"))

        def finish():
            self.busy = False
            self.form.set_sensitive(True)
            self.apply_button.set_sensitive(True)
            self.reset_button.set_sensitive(True)
            self.refresh_button.set_sensitive(True)

        def done(state):
            finish()
            self.populate(state)
            self.notice.set_text(tr("Settings applied. New column size affects newly opened windows.",
                                    "设置已应用。默认列宽仅影响新打开的窗口。") if self.group == "desktop" else
                                 tr("Input settings applied.", "输入设置已应用。"))

        def failed(error):
            finish()
            self.notice.set_text(str(error))

        self.panel.work(task, done, failed, commit=True)


class InputSettings(SettingsPage):
    group = "input"

    def build(self):
        wide = getattr(self.panel, "panel_width", 1200) >= 1020
        grid = pack(self.form, card_grid(wide, 12))

        left = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        ime_card = bento_card(tr("INPUT METHOD (FCITX 5)", "输入法框架（Fcitx 5）"),
                              tr("Wayland text-input-v3 input method configuration (Fcitx 5 / Rime)",
                                 "配置 Wayland 原生协议 text-input-v3 输入法与 Rime 方案"),
                              icon_name="input-keyboard-symbolic", live=True)
        pack(ime_card, self.button(tr("Configure Fcitx 5", "配置 Fcitx 5 输入法"),
                                   lambda: (self.panel.launch_external([self.panel.desktop_script(), "launch", "input"])
                                            if hasattr(self.panel, "launch_external") else self.panel.desktop("launch", "input"))))
        pack(left, ime_card)

        kbd = bento_card(tr("KEYBOARD & XKB", "键盘布局与重复速率"), icon_name="input-keyboard-symbolic",
                         live=True, panel=self.panel, config_id="niri.input")
        LIVE.register_strip(
            kbd, "niri.input",
            (("input", "keyboard", "repeat-delay"), ("input", "keyboard", "repeat-rate")),
            page_key="input",
        )
        self.entry(kbd, "keyboard_layout", tr("Keyboard layouts", "键盘布局"), "us / us,de")
        self.entry(kbd, "keyboard_variant", tr("Layout variants", "布局变体"), " / dvorak")
        self.entry(kbd, "keyboard_options", tr("XKB options", "XKB 选项"), "ctrl:nocaps,grp:win_space_toggle")
        self.number(kbd, "keyboard_repeat_delay", tr("Repeat delay (ms)", "按键重复延迟（毫秒）"), 25)
        self.number(kbd, "keyboard_repeat_rate", tr("Repeat rate (per second)", "按键重复速度（次/秒）"))
        test_entry = Gtk.Entry()
        test_entry.set_placeholder_text(tr("Hold a key here to test repeat delay & rate…", "在此按住任意键测试重复延迟与速度…"))
        pack(kbd, test_entry)
        self.check(kbd, "keyboard_numlock", tr("Num Lock at login", "登录时启用数字锁定"))
        self.choice(kbd, "keyboard_track_layout", tr("Remember layout", "记忆布局"),
                    [("global", tr("Globally", "全局")), ("window", tr("Per window", "每个窗口"))])
        pack(left, kbd)
        grid_add(grid, left)

        right = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        for kind, title in (("mouse", tr("MOUSE", "鼠标")), ("touchpad", tr("TOUCHPAD", "触控板"))):
            c = bento_card(title, icon_name="input-mouse-symbolic" if kind == "mouse" else "input-touchpad-symbolic",
                           live=True, panel=self.panel, config_id="niri.input")
            if kind == "mouse":
                LIVE.register_strip(c, "niri.input", (("input", "mouse", "accel-profile"),), page_key="input")
            else:
                LIVE.register_strip(
                    c, "niri.input",
                    (("input", "touchpad", "tap"), ("input", "touchpad", "natural-scroll")),
                    page_key="input",
                )
            self.number(c, kind + "_accel_speed", tr("Pointer speed", "指针速度"), 0.05)
            self.choice(c, kind + "_accel_profile", tr("Acceleration", "加速模式"),
                        [("flat", tr("None", "关闭")), ("adaptive", tr("Adaptive", "自适应"))])
            self.number(c, kind + "_scroll_factor", tr("Scroll speed", "滚动速度"), 0.1)
            self.check(c, kind + "_natural_scroll", tr("Natural scrolling", "自然滚动"))
            self.check(c, kind + "_left_handed", tr("Left-handed buttons", "左手按钮布局"))
            if kind == "touchpad":
                self.check(c, "touchpad_tap", tr("Tap to click", "轻触点击"))
                self.check(c, "touchpad_dwt", tr("Disable while typing", "输入时禁用"))
                self.check(c, "touchpad_disabled_on_external_mouse", tr("Disable with external mouse", "连接外部鼠标时禁用"))
                self.choice(c, "touchpad_scroll_method", tr("Scrolling method", "滚动方式"),
                            [("two-finger", tr("Two fingers", "双指")), ("edge", tr("Edge", "边缘"))])
            pack(right, c)
        grid_add(grid, right)


class DesktopSettings(SettingsPage):
    group = "desktop"
    SUBTABS = (
        ("layout", "Niri Layout & Borders", "Niri 布局与边框"),
        ("bar", "Top Bar & Island", "顶栏与灵动岛"),
        ("rules", "Window Rules & Motion", "窗口规则与动效"),
    )

    def build(self):
        wide = getattr(self.panel, "panel_width", 1200) >= 1020
        self.subtabs = SubtabBar(self.SUBTABS, lambda k: self.stack.set_visible_child_name(k))
        pack(self.form, self.subtabs)

        self.stack = Gtk.Stack()
        self.stack.set_hhomogeneous(False)
        self.stack.set_vhomogeneous(False)
        self.stack.set_transition_type(Gtk.StackTransitionType.CROSSFADE)
        self.stack.set_transition_duration(120)

        self.stack.add_named(self._build_layout_tab(wide), "layout")
        self.stack.add_named(self._build_bar_tab(wide), "bar")
        self.stack.add_named(self._build_rules_tab(wide), "rules")
        pack(self.form, self.stack, True)

    def _build_layout_tab(self, wide: bool) -> Gtk.Box:
        layout_tab = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        lgrid = pack(layout_tab, card_grid(wide, 12))
        self.win_card = bento_card(
            tr("WINDOWS & WORKSPACES", "窗口与工作区布局"),
            tr("Written to conf/desktop-settings.kdl (takes include-order precedence over conf/layout.kdl)",
               "写入 conf/desktop-settings.kdl，按引用顺序优先于 conf/layout.kdl 生效"),
            icon_name="focus-windows-symbolic", live=True,
            panel=self.panel, config_id=("niri.desktop_settings", "niri.layout"),
        )
        self.number(self.win_card, "gaps", tr("Window gaps (px)", "窗口间距（像素）"))
        self.number(self.win_card, "column_width", tr("Default column proportion", "默认列宽比例"), 0.05)
        self.choice(self.win_card, "column_center", tr("Center focused column", "居中聚焦列"),
                    [("never", tr("Never", "从不")), ("on-overflow", tr("When overflowing", "超出屏幕时")), ("always", tr("Always", "始终"))])
        self.choice(self.win_card, "default_column_display", tr("New column style", "新列显示方式"),
                    [("normal", tr("Tiled", "平铺")), ("tabbed", tr("Tabbed", "标签页"))])
        self.check(self.win_card, "always_center_single_column", tr("Center a single column", "单列时居中"))
        self.check(self.win_card, "empty_workspace_above_first", tr("Empty workspace above the first", "首个工作区上方保留空工作区"))
        self.check(self.win_card, "workspace_auto_back_and_forth", tr("Switch back when selecting current workspace", "再次选择当前工作区时返回上一工作区"))
        grid_add(lgrid, self.win_card)

        right_l = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self.b_card = bento_card(tr("BORDERS & FOCUS", "边框与焦点环"), icon_name="preferences-desktop-display-symbolic",
                                 live=True, panel=self.panel, config_id="niri.desktop_settings")
        LIVE.register_strip(
            self.b_card, "niri.desktop_settings",
            (("layout", "focus-ring", "width"), ("layout", "border")),
            page_key="desktop",
        )
        self.check(self.b_card, "focus_ring", tr("Show focus ring", "显示焦点环"))
        self.number(self.b_card, "focus_ring_width", tr("Focus ring width (px)", "焦点环宽度（像素）"))
        self.check(self.b_card, "border", tr("Show window borders", "显示窗口边框"))
        self.number(self.b_card, "border_width", tr("Border width (px)", "边框宽度（像素）"))
        self.check(self.b_card, "focus_follows_mouse", tr("Focus follows pointer", "焦点跟随鼠标"))
        pack(right_l, self.b_card)

        self.p_card = bento_card(tr("POINTER & CURSOR", "指针与光标"), icon_name="input-mouse-symbolic",
                                 live=True, panel=self.panel, config_id=("niri.desktop_settings", "niri.input"))
        LIVE.register_strip(
            self.p_card, "niri.desktop_settings",
            (("cursor", "xcursor-size"), ("cursor", "hide-when-typing")),
            page_key="desktop",
        )
        LIVE.register_strip(
            self.p_card, "niri.input",
            (("cursor", "xcursor-theme"),),
            page_key="desktop",
        )
        self.number(self.p_card, "cursor_size", tr("Cursor size (px)", "光标大小（像素）"), 2)
        self.check(self.p_card, "cursor_hide_when_typing", tr("Hide cursor while typing", "输入时隐藏光标"))
        pack(right_l, self.p_card)
        grid_add(lgrid, right_l)

        grid_add(lgrid, self._build_geometry_card(), full_width=True)
        self._load_layout_structured()
        return layout_tab

    def _build_geometry_card(self) -> Gtk.Box:
        self._layout_orig_text = ""
        self._layout_presets: list[float] = [0.33333, 0.5, 0.66667, 1.0]
        self._layout_shadow_color = "#00000072"
        self._layout_shadow_ox = 0
        self.geom_card = bento_card(
            tr("COLUMN PRESETS, SHADOW & TABS (conf/layout.kdl)", "预设列宽、阴影与标签样式（layout.kdl）"),
            tr("Edits preset-column-widths, shadow geometry, and tab-indicator; colors remain in theme/theme.kdl",
               "编辑预设列宽、阴影几何与标签指示条参数；配色仍由 theme/theme.kdl 管理"),
            icon_name="view-grid-symbolic", live=True,
            panel=self.panel, config_id="niri.layout",
        )
        LIVE.register_strip(
            self.geom_card, "niri.layout",
            (("layout", "shadow", "softness"), ("layout", "tab-indicator", "position")),
            page_key="desktop",
        )
        geom_card = self.geom_card
        pack(geom_card, wrap_label(tr("Preset column width proportions", "预设列宽比例档位"), "control-label"))
        self.preset_flow = Gtk.FlowBox()
        self.preset_flow.set_selection_mode(Gtk.SelectionMode.NONE)
        self.preset_flow.set_column_spacing(4)
        self.preset_flow.set_row_spacing(4)
        pack(geom_card, self.preset_flow)
        preset_add_row = pack(geom_card, Gtk.Box(spacing=6))
        self.preset_add_spin = Gtk.SpinButton.new_with_range(0.15, 1.0, 0.05)
        self.preset_add_spin.set_digits(3)
        self.preset_add_spin.set_value(0.5)
        pack(preset_add_row, self.preset_add_spin)
        preset_add_btn = style(Gtk.Button(label=tr("Add width", "添加比例")), "small-button")
        preset_add_btn.connect("clicked", lambda _: self._add_preset_width())
        pack(preset_add_row, preset_add_btn)

        self.sh_on_sw = Gtk.Switch()
        self.sh_on_sw.set_active(True)
        pack(geom_card, setting_row(tr("Window drop shadow", "启用窗口阴影"), self.sh_on_sw))
        self.sh_soft_spin = Gtk.SpinButton.new_with_range(0, 100, 2)
        self.sh_soft_spin.set_value(40)
        pack(geom_card, setting_row(tr("Shadow softness", "阴影柔化半径"), self.sh_soft_spin))
        self.sh_spread_spin = Gtk.SpinButton.new_with_range(0, 32, 1)
        self.sh_spread_spin.set_value(3)
        pack(geom_card, setting_row(tr("Shadow spread", "阴影扩散像素"), self.sh_spread_spin))
        self.sh_oy_spin = Gtk.SpinButton.new_with_range(-40, 40, 2)
        self.sh_oy_spin.set_value(12)
        pack(geom_card, setting_row(tr("Shadow vertical offset", "阴影纵向偏移"), self.sh_oy_spin))

        self.tab_pos_combo = Gtk.ComboBoxText()
        for pos, en, zh in (
            ("top", "Top", "顶部"),
            ("bottom", "Bottom", "底部"),
            ("left", "Left", "左侧"),
            ("right", "Right", "右侧"),
        ):
            self.tab_pos_combo.append(pos, tr(en, zh))
        self.tab_pos_combo.set_active_id("top")
        pack(geom_card, setting_row(tr("Tab indicator position", "标签指示条位置"), self.tab_pos_combo))
        self.tab_gaps_spin = Gtk.SpinButton.new_with_range(0, 32, 1)
        self.tab_gaps_spin.set_value(6)
        pack(geom_card, setting_row(tr("Tab indicator gap (px)", "标签间距（像素）"), self.tab_gaps_spin))
        self.tab_rad_spin = Gtk.SpinButton.new_with_range(0, 24, 1)
        self.tab_rad_spin.set_value(8)
        pack(geom_card, setting_row(tr("Tab indicator corner radius", "标签指示条圆角"), self.tab_rad_spin))

        geom_save = style(Gtk.Button(label=tr("Review Diff & Save layout.kdl", "对比差异并保存布局")), "accent-button")
        geom_save.get_style_context().add_class("small-button")
        geom_save.connect("clicked", lambda _: self._save_layout_structured())
        pack(geom_card, geom_save)
        return geom_card

    def _build_bar_tab(self, wide: bool) -> Gtk.Box:
        bar_tab = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        bgrid = pack(bar_tab, card_grid(wide, 12))
        bar_card = bento_card(
            tr("TOP BAR MODULES", "顶栏模块显隐"),
            tr("Show or hide individual Eww top-bar widgets live without restarting the bar",
               "实时控制 Eww 顶栏各模块的显示状态，无需重启状态栏"),
            icon_name="view-grid-symbolic", live=True, requires=("eww",),
        )
        for k, en, zh in (
            ("desktop.bar_show_perf", "Show performance mode button", "显示性能模式切换按钮"),
            ("desktop.bar_show_telemetry", "Show CPU / RAM / TEMP metrics", "显示 CPU / 内存 / 温度读数"),
            ("desktop.bar_show_network", "Show network speed indicator", "显示实时网速"),
            ("desktop.bar_show_bt", "Show Bluetooth status indicator", "显示蓝牙状态图标"),
            ("desktop.bar_show_tray", "Show system tray icons", "显示系统托盘图标"),
        ):
            pack(bar_card, omni_switch(self.panel, k, tr(en, zh))[0])
        grid_add(bgrid, bar_card)

        isl_card = bento_card(
            tr("DYNAMIC ISLAND & CLOCK", "顶部居中状态岛与时钟"),
            tr("Configures center status island clock format, date display, and OSD auto-collapse duration",
               "配置顶部居中灵动岛的时钟制式、日期显示与弹窗自动收起时长"),
            icon_name="preferences-system-time-symbolic", live=True, requires=("eww",),
        )
        pack(isl_card, omni_switch(self.panel, "desktop.island_clock_24h", tr("24-hour clock format", "使用 24 小时制时钟"))[0])
        pack(isl_card, omni_switch(self.panel, "desktop.island_show_date", tr("Show date alongside clock on wide screens", "宽屏下在时钟旁显示日期"))[0])
        pack(isl_card, omni_slider(self.panel, "desktop.island_timeout_sec", tr("OSD auto-collapse duration", "状态岛弹窗自动收起时长"), 2, 12, 1, unit="s")[0])
        grid_add(bgrid, isl_card)
        return bar_tab

    def _build_rules_tab(self, wide: bool) -> Gtk.Box:
        rules_tab = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        rgrid = pack(rules_tab, card_grid(wide, 12))
        anim_card = bento_card(
            tr("ANIMATIONS & OVERVIEW", "合成器动画与工作区总览"),
            tr("Updates conf/animations.kdl, checks with niri validate, and reloads live",
               "更新 conf/animations.kdl，经配置校验后实时重载"),
            icon_name="preferences-desktop-multitasking-symbolic", live=True,
            requires=("niri",), panel=self.panel, config_id="niri.animations",
        )
        pack(anim_card, omni_slider(self.panel, "desktop.anim_speed", tr("Compositor animation speed", "合成器动画速度倍率"), 0.5, 2.0, 0.1, unit="×")[0])
        pack(anim_card, omni_slider(self.panel, "desktop.overview_zoom", tr("Overview workspace zoom", "工作区总览缩放比例"), 35, 80, 5, unit="%")[0])
        grid_add(rgrid, anim_card)

        rules_card = bento_card(
            tr("WINDOW RULES (conf/windows*.kdl)", "窗口规则文件（conf/windows*.kdl）"),
            tr("General rules in conf/windows.kdl · Game rules in conf/window-rules-games.kdl",
               "通用规则位于 conf/windows.kdl，游戏窗口规则位于 conf/window-rules-games.kdl"),
            icon_name="focus-windows-symbolic", live=True,
            panel=self.panel, config_id=("niri.windows", "niri.games"),
        )
        LIVE.register_strip(rules_card, "niri.windows", (("window-rule:global", "geometry-corner-radius"),), page_key="desktop")
        LIVE.register_strip(rules_card, "niri.games", (("window-rules-games:0", "variable-refresh-rate"),), page_key="desktop")
        pack(rules_card, wrap_label(
            tr("Window rules are split across conf/windows.kdl, conf/window-rules-games.kdl, and conf/local.kdl for isolated editing.",
               "Niri 规则按用途拆分为 conf/windows.kdl、conf/window-rules-games.kdl 与 conf/local.kdl，便于独立维护。"),
            "hint",
        ))
        edit_btn = style(Gtk.Button(label=tr("Reload Niri & Desktop Components", "重载 Niri 与桌面组件")), "small-button")
        edit_btn.connect("clicked", lambda _: self.panel.launch_external([self.panel.desktop_script(), "reload"]))
        pack(rules_card, edit_btn)
        grid_add(rgrid, rules_card)
        return rules_tab

    def _rebuild_preset_chips(self):
        if not snapshot_changed(self.preset_flow, tuple(self._layout_presets)):
            return
        clear_container(self.preset_flow)
        for val in self._layout_presets:
            btn = style(Gtk.Button(label=f"{val:g} ×"), "prov-action")
            btn.connect("clicked", lambda _b, v=val: self._remove_preset_width(v))
            self.preset_flow.add(btn)
        self.preset_flow.show_all()

    def _add_preset_width(self):
        val = round(self.preset_add_spin.get_value(), 5)
        if val not in self._layout_presets:
            self._layout_presets.append(val)
            self._layout_presets.sort()
            self._rebuild_preset_chips()

    def _remove_preset_width(self, val: float):
        if len(self._layout_presets) > 1 and val in self._layout_presets:
            self._layout_presets.remove(val)
            self._rebuild_preset_chips()

    def _read_state_payload(self):
        state = dict(backend.read_state())
        raw = cfg_backend.read_config("niri.layout").get("content", "")
        state["_layout_bundle"] = (raw, kdl_resolver.effective(("layout", "gaps")))
        return state

    def _load_layout_structured(self, bundle=None):
        if bundle is not None:
            raw, gaps_res = bundle
        else:
            raw = cfg_backend.read_config("niri.layout").get("content", "")
            gaps_res = kdl_resolver.effective(("layout", "gaps"))
        self._layout_orig_text = raw
        parsed = config_structured.layout_parse(raw)
        self._layout_presets = list(parsed["preset_column_widths"])
        self._rebuild_preset_chips()
        sh = parsed["shadow"]
        self._layout_shadow_color = sh.get("color", "#00000072")
        self._layout_shadow_ox = int(sh.get("offset_x", 0))
        self.sh_on_sw.set_active(bool(sh.get("on", True)))
        self.sh_soft_spin.set_value(int(sh.get("softness", 40)))
        self.sh_spread_spin.set_value(int(sh.get("spread", 3)))
        self.sh_oy_spin.set_value(int(sh.get("offset_y", 12)))
        ti = parsed["tab_indicator"]
        self.tab_pos_combo.set_active_id(str(ti.get("position", "top")))
        self.tab_gaps_spin.set_value(int(ti.get("gaps_between_tabs", 6)))
        self.tab_rad_spin.set_value(int(ti.get("corner_radius", 8)))

        strips = getattr(self.win_card, "provenance_strips", ())
        if strips and gaps_res.effective is not None:
            strips[0].update_manual(
                "live",
                gaps_res.path or "conf/desktop-settings.kdl",
                line=gaps_res.line,
                values_text=gaps_res.summary_i18n(),
                tooltip=gaps_res.summary_text(),
            )
            if len(strips) >= 2 and gaps_res.shadowed:
                sh_hit = gaps_res.shadowed[0]
                strips[1]._secondary_shadow = True
                strips[1].update_manual(
                    "ro",
                    sh_hit.path,
                    line=sh_hit.line,
                    values_text=tr(f"Shadowed by {gaps_res.effective.short_loc}", f"已被 {gaps_res.effective.short_loc} 覆盖"),
                    tooltip=gaps_res.summary_text(),
                )

    def _save_layout_structured(self):
        data = {
            "preset_column_widths": list(self._layout_presets),
            "shadow": {
                "on": self.sh_on_sw.get_active(),
                "softness": self.sh_soft_spin.get_value_as_int(),
                "spread": self.sh_spread_spin.get_value_as_int(),
                "offset_x": self._layout_shadow_ox,
                "offset_y": self.sh_oy_spin.get_value_as_int(),
                "color": self._layout_shadow_color,
            },
            "tab_indicator": {
                "position": self.tab_pos_combo.get_active_id() or "top",
                "gaps_between_tabs": self.tab_gaps_spin.get_value_as_int(),
                "corner_radius": self.tab_rad_spin.get_value_as_int(),
            },
        }
        rendered = config_structured.layout_render(data, orig_text=self._layout_orig_text)
        panel_configs.open_config(self.panel, "niri.layout", show_diff=True, proposed_text=rendered)

    def populate(self, state):
        super().populate(state)
        self._load_layout_structured(bundle=state.get("_layout_bundle"))

    def select_subtab(self, key: str | None):
        if key and hasattr(self, "subtabs"):
            self.subtabs.select(key, notify=True)

    def cycle_subtab(self, delta: int):
        if hasattr(self, "subtabs"):
            self.subtabs.cycle(delta)
