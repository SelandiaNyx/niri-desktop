"""Overview page: live system telemetry gauges, waveform, quick toggles, media controls, and sliders."""
from __future__ import annotations

import logging
import re
import shutil
import subprocess

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, Gtk, Pango

from _panel_runtime import guarded, widget_alive
from control_widgets import card_grid, grid_add, icon, icon_button, pack, style
from drafting_widgets import PhiGauge, TelemetryWaveform
from i18n import tr
from media_controls import MediaControls
import network_backend
import night_light
from omni_ui import PerformanceQuickStrip
import performance_backend as perf_backend

_LOG = logging.getLogger(__name__)
_NUM_RE = re.compile(r"(\d+(?:\.\d+)?)")


def text(content: str, css: str, chars: int = 18) -> Gtk.Label:
    widget = style(Gtk.Label(label=content, xalign=0), css)
    widget.set_ellipsize(Pango.EllipsizeMode.END)
    widget.set_max_width_chars(chars)
    return widget


def _probe_mic_muted() -> bool:
    if not shutil.which("wpctl"):
        return False
    try:
        res = subprocess.run(
            ["wpctl", "get-volume", "@DEFAULT_AUDIO_SOURCE@"],
            capture_output=True, text=True, timeout=2,
        )
        return "[MUTED]" in res.stdout
    except (OSError, subprocess.SubprocessError):
        return False


def _probe_airplane_mode() -> bool:
    return network_backend.read_airplane_mode()


def _parse_metric(raw: str) -> float | None:
    match = _NUM_RE.search(raw or "")
    if not match:
        return None
    try:
        return float(match.group(1))
    except ValueError:
        return None


def _sync_aux_tile(panel, tile_ref: tuple[Gtk.ToggleButton, Gtk.Label, Gtk.Box] | None, active: bool, label_txt: str) -> None:
    if tile_ref is None:
        return
    btn, lbl, group = tile_ref
    if not widget_alive(btn, panel):
        return
    with guarded(panel, "updating_tiles"):
        btn.set_active(bool(active))
    lbl.set_text(label_txt)
    ctx = group.get_style_context()
    (ctx.add_class if active else ctx.remove_class)("active")


def _make_tile(
    panel,
    key: str,
    title: str,
    image: str,
    callback,
    details=None,
    *,
    register_live: bool = True,
    initial_active: bool = False,
    initial_state: str | None = None,
    available: bool = True,
    unavailable_hint: str = "",
) -> Gtk.Box:
    group = style(Gtk.Box(spacing=0), "quick-tile")
    group.set_hexpand(True)
    toggle = style(Gtk.ToggleButton(), "quick-toggle")
    toggle.set_active(bool(initial_active) if available else False)
    toggle.set_sensitive(False if register_live else available)
    if not available and unavailable_hint:
        group.get_style_context().add_class("omni-row-locked")
        group.set_tooltip_text(unavailable_hint)
    if initial_active and available:
        group.get_style_context().add_class("active")

    content = Gtk.Box(spacing=8)
    badge = style(Gtk.Box(), "quick-icon")
    badge.set_valign(Gtk.Align.CENTER)
    pack(badge, icon(image, 16))
    pack(content, badge)
    copy = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=1)
    copy.set_valign(Gtk.Align.CENTER)
    pack(copy, text(title, "quick-title", 12))
    state_lbl = pack(copy, text(initial_state if initial_state is not None else tr("Checking…", "检测中…"), "quick-state", 14))
    pack(content, copy, True)
    toggle.add(content)

    def changed(btn):
        if not available or getattr(panel, "updating_tiles", False):
            return
        active = btn.get_active()
        ctx = group.get_style_context()
        (ctx.add_class if active else ctx.remove_class)("active")
        if register_live:
            btn.set_sensitive(False)
            callback()
        else:
            callback(active, state_lbl, (btn, state_lbl, group))

    toggle.connect("toggled", changed)
    pack(group, toggle, True)
    if details:
        action_cb = details if callable(details) else (lambda: panel.select_control_tab("network"))

        def _on_tile_button(_widget, event, cb=action_cb):
            if event.button == Gdk.BUTTON_SECONDARY:
                cb()
                return True
            return False

        toggle.connect("button-press-event", _on_tile_button)
        disclosure, _ = icon_button(
            "pan-end-symbolic",
            tr(f"{title} settings", f"进入{title}设置"),
            action_cb,
            "quick-disclosure",
        )
        pack(group, disclosure)

    if register_live:
        panel.tiles[key] = (toggle, state_lbl)
        panel.tile_groups[key] = group
    else:
        panel.aux_tiles[key] = (toggle, state_lbl, group)
        if key == "airplane":
            panel.airplane_tile = (toggle, state_lbl, group)
    return group


def _build_telemetry_section(panel, wide_hero: bool) -> Gtk.Box:
    instruments = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10), "cockpit-instruments")
    inst_head = pack(instruments, style(Gtk.Box(spacing=8), "cockpit-section-head"))
    pack(inst_head, text(tr("SYSTEM TELEMETRY", "系统实时监控"), "eyebrow", 36), True)
    mon_btn = style(Gtk.Button(label=tr("Monitor →", "详细监控 →")), "flat")
    mon_btn.get_style_context().add_class("small-button")
    mon_btn.set_tooltip_text(tr("Open Monitor & Processes", "打开性能监控与进程管理"))
    mon_btn.connect("clicked", lambda _: panel.select_control_tab("monitor"))
    pack(inst_head, mon_btn)

    gauge_grid = Gtk.Grid(column_spacing=8, row_spacing=8, column_homogeneous=True)
    panel.quick_gauges = {
        "cpu": PhiGauge("CPU", "%", max_value=100.0, warn_threshold=90.0, size=92),
        "gpu": PhiGauge("GPU", "%", max_value=100.0, warn_threshold=90.0, size=92),
        "memory": PhiGauge("RAM", "%", max_value=100.0, warn_threshold=90.0, size=92),
        "temp": PhiGauge("TEMP", "°C", max_value=105.0, warn_threshold=85.0, size=92),
    }
    g_cols = 4 if wide_hero else 2
    for idx, g_key in enumerate(("cpu", "gpu", "memory", "temp")):
        gauge_grid.attach(panel.quick_gauges[g_key], idx % g_cols, idx // g_cols, 1, 1)
    pack(instruments, gauge_grid)

    wave_well = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4), "waveform-well")
    panel.quick_waveform = TelemetryWaveform(max_points=60, height=64, unit="%", limit=90.0, caption="CPU 60S")
    pack(wave_well, panel.quick_waveform)
    pack(instruments, wave_well)

    pulse_btn = style(Gtk.Button(), "flat")
    pulse_btn.set_tooltip_text(tr("Open Monitor & Processes", "打开性能监控与进程管理"))
    pulse_btn.connect("clicked", lambda _: panel.select_control_tab("monitor"))
    pulse = style(Gtk.Box(spacing=10), "pulse-card")
    pulse_btn.add(pulse)
    pack(instruments, pulse_btn)
    panel.quick_pulse = {}
    for key, title_txt in (("cpu", "CPU"), ("memory", "RAM"), ("gpu", "GPU"), ("network", "NET"), ("temp", "TEMP")):
        item = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=1), "pulse-item")
        item.get_style_context().add_class(f"pulse-{key}")
        pack(item, text(title_txt, "pulse-label", 10))
        lbl = pack(item, text("—", "pulse-value", 24))
        panel.quick_pulse[key] = lbl
        pack(pulse, item, True)
        if key in panel.quick_gauges:
            def _sync_gauge(widget, _pspec, k=key):
                val = _parse_metric(widget.get_text())
                panel.quick_gauges[k].set_value(val, f"{val:.0f}" if val is not None else "—")
                if k == "cpu" and val is not None:
                    panel.quick_waveform.push(val)
            lbl.connect("notify::label", _sync_gauge)
    return instruments


def _make_aux_handlers(panel):
    def _toggle_night_light(active: bool, lbl: Gtk.Label, tile_ref):
        btn = tile_ref[0]
        btn.set_sensitive(False)
        lbl.set_text(tr("Updating…", "切换中…"))

        def op():
            prev = night_light.load_settings()
            saved = night_light.save_settings({**prev, "enabled": active})
            ok, msg = night_light.apply_gamma(saved)
            if active and not ok:
                saved = night_light.save_settings({**prev, "enabled": False})
            return saved, ok, msg

        def done(res):
            if not widget_alive(btn, panel):
                return
            btn.set_sensitive(True)
            saved, ok, msg = res
            on = bool(active and ok)
            kelvin = saved.get("kelvin", 4200)
            _sync_aux_tile(panel, tile_ref, on, f"{kelvin}K" if on else tr("Off", "已关闭"))
            panel.feedback(msg, active and not ok)

        def failed(err):
            if not widget_alive(btn, panel):
                return
            btn.set_sensitive(True)
            _sync_aux_tile(panel, tile_ref, not active, tr("Off", "已关闭") if active else tr("On", "已开启"))
            panel.feedback(str(err), True)

        if hasattr(panel, "work"):
            panel.work(op, done, failed, commit=True)

    def _toggle_gaming_turbo(active: bool, lbl: Gtk.Label, tile_ref):
        btn = tile_ref[0]
        target = "gaming" if active else "balanced"
        btn.set_sensitive(False)
        lbl.set_text(tr("Gaming", "游戏模式") if active else tr("Balanced", "平衡模式"))

        def op():
            st = perf_backend.set_mode(target)
            try:
                import island
                island.send("perf", **perf_backend.bar_payload())
            except (ImportError, OSError, RuntimeError, ValueError) as exc:
                _LOG.debug("Could not notify island after perf toggle: %s", exc)
            return st

        def done(st):
            btn.set_sensitive(True)
            is_gm = (st or {}).get("mode") == "gaming"
            _sync_aux_tile(panel, tile_ref, is_gm, tr("Gaming", "游戏模式") if is_gm else tr("Balanced", "平衡模式"))
            if hasattr(panel, "sync_header_perf"):
                panel.sync_header_perf(st)
            if hasattr(panel, "feedback"):
                mode_lbl = (st or {}).get("label", target)
                panel.feedback(tr(f"Performance mode: {mode_lbl}", f"已切换性能模式：{mode_lbl}"))

        def failed(err):
            btn.set_sensitive(True)
            _sync_aux_tile(panel, tile_ref, not active, tr("Balanced", "平衡模式") if active else tr("Gaming", "游戏模式"))
            panel.feedback(str(err), True)

        if hasattr(panel, "work"):
            panel.work(op, done, failed, commit=True)

    def _toggle_mic_mute(active: bool, lbl: Gtk.Label, tile_ref):
        btn = tile_ref[0]
        btn.set_sensitive(False)
        lbl.set_text(tr("Muted", "已静音") if active else tr("Active", "收音中"))

        def op():
            subprocess.run(
                ["wpctl", "set-mute", "@DEFAULT_AUDIO_SOURCE@", "1" if active else "0"],
                capture_output=True, text=True, timeout=3, check=True,
            )

        def done(_res):
            btn.set_sensitive(True)
            panel.feedback(tr(
                "Microphone muted" if active else "Microphone unmuted",
                "麦克风已静音" if active else "麦克风已恢复收音",
            ))

        def failed(err):
            btn.set_sensitive(True)
            _sync_aux_tile(panel, tile_ref, not active, tr("Active", "收音中") if active else tr("Muted", "已静音"))
            panel.feedback(str(err), True)

        if hasattr(panel, "work"):
            panel.work(op, done, failed, commit=True)

    def _toggle_airplane(active: bool, lbl: Gtk.Label, tile_ref):
        btn = tile_ref[0]
        lbl.set_text(tr("Radios Off", "射频已关") if active else tr("Off", "已关闭"))
        btn.set_sensitive(False)

        def done(res):
            btn.set_sensitive(True)
            if active:
                msg = tr("Airplane mode enabled (Wi-Fi & Bluetooth off)", "飞行模式已开启（已关闭 Wi-Fi 与蓝牙）")
            elif res and (res.get("restored_wifi") or res.get("restored_bluetooth")):
                msg = tr("Airplane mode disabled (prior radios restored)", "飞行模式已关闭（已恢复先前无线开关）")
            else:
                msg = tr("Airplane mode disabled", "飞行模式已关闭")
            panel.feedback(msg)
            if hasattr(panel, "refresh_control"):
                panel.refresh_control()

        def failed(err):
            btn.set_sensitive(True)
            _sync_aux_tile(panel, tile_ref, not active, tr("Off", "已关闭") if active else tr("Radios Off", "射频已关"))
            panel.feedback(str(err), True)
            if hasattr(panel, "refresh_control"):
                panel.refresh_control()

        if hasattr(panel, "work"):
            panel.work(lambda: network_backend.set_airplane_mode(bool(active)), done, failed, commit=True)

    return _toggle_night_light, _toggle_gaming_turbo, _toggle_mic_mute, _toggle_airplane


def _build_toggles_section(panel) -> Gtk.Box:
    controls_col = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10), "cockpit-controls")
    panel.quick_perf_strip = pack(controls_col, PerformanceQuickStrip(panel, compact=True))
    strip_kids = panel.quick_perf_strip.get_children()
    if strip_kids and isinstance(strip_kids[0], Gtk.Container):
        hdr_kids = strip_kids[0].get_children()
        if hdr_kids and isinstance(hdr_kids[0], Gtk.Label):
            hdr_kids[0].set_line_wrap(False)
            hdr_kids[0].set_ellipsize(Pango.EllipsizeMode.END)

    toggles_grid = Gtk.Grid(column_spacing=8, row_spacing=8, column_homogeneous=True)
    pack(controls_col, toggles_grid)

    has_wlsunset = bool(night_light.detect_backend())
    nl_cfg = night_light.load_settings()
    has_wpctl = bool(shutil.which("wpctl"))
    has_nmcli = bool(shutil.which("nmcli") or shutil.which("rfkill"))
    toggle_nl, toggle_gm, toggle_mic, toggle_air = _make_aux_handlers(panel)

    all_tiles = (
        _make_tile(panel, "wifi", tr("Wi-Fi", "无线网络"), "network-wireless-symbolic", panel.toggle_wifi,
                   lambda: panel.select_control_tab("network")),
        _make_tile(panel, "bluetooth", tr("Bluetooth", "蓝牙"), "bluetooth-active-symbolic", panel.toggle_bluetooth,
                   lambda: panel.select_control_tab("bluetooth")),
        _make_tile(panel, "dnd", tr("Do Not Disturb", "勿扰模式"), "notifications-disabled-symbolic", panel.toggle_dnd,
                   lambda: panel.select_control_tab("notifications")),
        _make_tile(panel, "idle", tr("Stay awake", "保持唤醒"), "display-brightness-symbolic", panel.toggle_idle,
                   lambda: panel.select_control_tab("power")),
        _make_tile(
            panel, "nightlight", tr("Night Light", "夜间色温"), "weather-clear-night-symbolic",
            toggle_nl, lambda: panel.select_control_tab("displays"),
            register_live=False,
            initial_active=bool(nl_cfg.get("enabled")) and has_wlsunset,
            initial_state=(f"{nl_cfg.get('kelvin', 4200)}K" if nl_cfg.get("enabled") else tr("Off", "已关闭")) if has_wlsunset else tr("Needs wlsunset", "缺 wlsunset"),
            available=has_wlsunset,
            unavailable_hint=tr("wlsunset is not installed; install from Displays to enable", "未安装 wlsunset，请前往屏幕页安装以启用色温调节"),
        ),
        _make_tile(
            panel, "gamemode", tr("Gaming Mode", "游戏模式"), "input-gaming-symbolic",
            toggle_gm, lambda: panel.select_control_tab("gaming"),
            register_live=False,
            initial_active=False,
            initial_state=tr("Checking…", "检测中…"),
        ),
        _make_tile(
            panel, "micmute", tr("Mic Mute", "麦克风静音"), "microphone-sensitivity-muted-symbolic",
            toggle_mic, lambda: panel.select_control_tab("sound"),
            register_live=False,
            initial_active=False,
            initial_state=tr("Checking…", "检测中…") if has_wpctl else tr("Needs wireplumber", "缺 wireplumber"),
            available=has_wpctl,
            unavailable_hint=tr("Install wireplumber (wpctl) to control microphone mute", "需安装 wireplumber（wpctl）才可控制麦克风静音"),
        ),
        _make_tile(
            panel, "airplane", tr("Airplane Mode", "飞行模式"), "airplane-mode-symbolic",
            toggle_air, lambda: panel.select_control_tab("network"),
            register_live=False,
            initial_active=False,
            initial_state=tr("Checking…", "检测中…") if has_nmcli else tr("Needs nmcli", "缺 nmcli"),
            available=has_nmcli,
            unavailable_hint=tr("Install networkmanager (nmcli) to control airplane mode", "需安装 networkmanager（nmcli）才可控制飞行模式"),
        ),
    )
    for idx, widget in enumerate(all_tiles):
        toggles_grid.attach(widget, idx % 2, idx // 2, 1, 1)

    # Probe initial aux tile states off the GTK main thread.
    if hasattr(panel, "work"):
        def _probe_aux():
            return (
                perf_backend.read_state().get("mode") == "gaming",
                _probe_mic_muted() if has_wpctl else False,
                _probe_airplane_mode() if has_nmcli else False,
            )

        def _apply_aux(res):
            is_gm, mic_muted, air_on = res
            _sync_aux_tile(panel, panel.aux_tiles.get("gamemode"), is_gm,
                           tr("Gaming", "游戏模式") if is_gm else tr("Balanced", "平衡模式"))
            if has_wpctl:
                _sync_aux_tile(panel, panel.aux_tiles.get("micmute"), mic_muted,
                               tr("Muted", "已静音") if mic_muted else tr("Active", "收音中"))
            if has_nmcli:
                _sync_aux_tile(panel, panel.aux_tiles.get("airplane"), air_on,
                               tr("Radios Off", "射频已关") if air_on else tr("Off", "已关闭"))

        panel.work(_probe_aux, _apply_aux, lambda _e: None)
    return controls_col


def _make_slider(panel, parent: Gtk.Box, key: str, title_txt: str, image: str, device: str | None = None, details=None) -> Gtk.Box:
    group = pack(parent, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=3))
    heading = pack(group, Gtk.Box(spacing=6))
    pack(heading, text(title_txt, "quick-slider-label", 22), True)
    value = pack(heading, text("—", "quick-slider-value", 12))
    value.set_xalign(1)
    if details:
        disclosure, _ = icon_button(
            "pan-end-symbolic",
            tr(f"{title_txt} settings", f"进入{title_txt}设置"),
            details,
            "quick-inline-disclosure",
        )
        pack(heading, disclosure)
    row = pack(group, Gtk.Box(spacing=8))
    if device:
        mute, _ = icon_button(
            image,
            tr(f"Mute {title_txt}", f"静音{title_txt}"),
            lambda d=device: panel.action(["wpctl", "set-mute", d, "toggle"]),
            "quick-mute",
        )
        panel.mute_buttons[key] = mute
        pack(row, mute)
    else:
        pack(row, icon(image, 16))
    upper = perf_backend.audio_volume_max_percent() if key == "volume" else 100
    scale = Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, 0, upper, 1)
    scale.set_draw_value(False)
    scale.set_sensitive(False)
    scale.connect("value-changed", panel.scale_changed, key)
    scale.connect("button-press-event", panel.scale_drag_start, key)
    scale.connect("button-release-event", panel.scale_drag_end, key)
    scale.connect("focus-out-event", panel.scale_drag_end, key)
    panel.scales[key] = scale
    panel.scale_values[key] = value
    pack(row, scale, True)
    return group


def _build_more_controls(panel, body: Gtk.Box) -> None:
    panel.quick_details_button = Gtk.ToggleButton()
    panel.quick_details_button.get_style_context().add_class("quick-details-toggle")
    details = panel.quick_details_button
    details_row = Gtk.Box(spacing=8)
    pack(details_row, icon("view-more-symbolic", 16))
    pack(details_row, text(tr("More controls", "更多控制"), "quick-details-label", 20), True)
    panel.quick_details_arrow = pack(details_row, icon("pan-down-symbolic", 16))
    details.add(details_row)

    panel.quick_details_revealer = Gtk.Revealer()
    panel.quick_details_revealer.set_transition_type(Gtk.RevealerTransitionType.SLIDE_DOWN)
    panel.quick_details_revealer.set_transition_duration(160)
    panel.quick_details_revealer.set_reveal_child(False)

    def _toggle_details(btn):
        expanded = btn.get_active()
        panel.quick_details_revealer.set_reveal_child(expanded)
        panel.quick_details_arrow.set_from_icon_name(
            "pan-up-symbolic" if expanded else "pan-down-symbolic",
            Gtk.IconSize.BUTTON,
        )

    details.connect("toggled", _toggle_details)
    extra = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10), "quick-extra")
    panel.quick_details_revealer.add(extra)
    pack(body, details)
    pack(body, panel.quick_details_revealer)
    pack(extra, text(tr("Brightness target", "亮度调节目标屏幕"), "quick-slider-label", 28))
    panel.brightness_combo = panel.audio_combo()
    panel.brightness_combo.set_sensitive(False)
    panel.brightness_combo.connect("changed", panel.brightness_selected)
    pack(extra, panel.brightness_combo)
    panel.backlight_note = pack(extra, panel.compact_label())
    _make_slider(panel, extra, "microphone", tr("Microphone", "麦克风"), "audio-input-microphone-symbolic", "@DEFAULT_AUDIO_SOURCE@")
    pack(extra, text(tr("ACPI power profile (power-profiles-daemon)", "硬件电源模式（power-profiles-daemon）"), "quick-slider-label", 36))
    panel.profile_combo = Gtk.ComboBoxText()
    panel.profile_combo.set_sensitive(False)
    panel.profile_combo.connect("changed", panel.profile_changed)
    pack(extra, panel.profile_combo)
    panel.profile_note = pack(extra, panel.compact_label(tr("Checking…", "正在检测…")))

    utility = pack(extra, Gtk.Box(spacing=8))
    for title_txt, name, callback in (
        (tr("Config Files", "配置文件"), "document-properties-symbolic", lambda: panel.select_control_tab("configs")),
        (tr("Audit & Defaults", "配置体检与恢复"), "edit-undo-symbolic", lambda: panel.select_control_tab("backup", subtab="recovery")),
        (tr("Software Suites", "软件套件"), "system-software-install-symbolic", lambda: panel.select_control_tab("packages")),
        (tr("Appearance & Themes", "外观与主题"), "preferences-desktop-appearance-symbolic", lambda: panel.select_control_tab("appearance")),
        (tr("Shortcuts", "快捷键"), "input-keyboard-symbolic", lambda: panel.launch_external([panel.desktop_script(), "shortcuts"])),
        (tr("AI Sidebar", "AI 侧栏"), "system-search-symbolic", lambda: panel.launch_external([panel.desktop_script(), "ai"])),
        (tr("Refresh", "刷新"), "view-refresh-symbolic", panel.manual_refresh_control),
    ):
        item, _ = icon_button(name, title_txt, callback, "quick-utility", title_txt)
        pack(utility, item, True)
        if name == "view-refresh-symbolic":
            panel.quick_refresh_button = item


def _build_footer_dock(panel, body: Gtk.Box) -> None:
    footer = pack(body, style(Gtk.Grid(column_spacing=8, row_spacing=8, column_homogeneous=True), "quick-footer"))
    for index, (title_txt, name, callback) in enumerate((
        (tr("Screenshot", "截图"), "camera-photo-symbolic", lambda: panel.launch(["niri", "msg", "action", "screenshot"])),
        (tr("Clipboard", "剪贴板"), "edit-paste-symbolic", lambda: panel.launch_external([panel.desktop_script(), "clipboard"])),
        (tr("Notifications", "通知"), "preferences-system-notifications-symbolic", lambda: panel.launch_external(["swaync-client", "--skip-wait", "-t"])),
        (tr("Lock", "锁屏"), "system-lock-screen-symbolic", lambda: panel.desktop("lock")),
        (tr("Power", "电源"), "system-shutdown-symbolic", lambda: panel.desktop("power")),
    )):
        item, _ = icon_button(name, title_txt, callback, "quick-utility", title_txt)
        item.set_hexpand(True)
        footer.attach(
            item,
            index % 2 if panel.panel_width < 650 else index,
            index // 2 if panel.panel_width < 650 else 0,
            1, 1,
        )
        if name == "preferences-system-notifications-symbolic":
            panel.notification_button = item
        if name == "system-shutdown-symbolic":
            panel.power_button = item
            item.get_style_context().add_class("power-button")


def build_overview(panel) -> Gtk.Box:
    body = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=13), "quick-overview")
    panel.tiles, panel.tile_groups, panel.aux_tiles = {}, {}, {}
    panel.updating_tiles = False
    panel.airplane_tile = None
    wide_hero = panel.panel_width >= 900

    top_grid = pack(body, card_grid(wide_hero, spacing=13))
    grid_add(top_grid, _build_telemetry_section(panel, wide_hero), span=5)
    grid_add(top_grid, _build_toggles_section(panel), span=3)

    lower_grid = pack(body, card_grid(wide_hero, spacing=13))
    panel.media_controls = MediaControls(panel)
    panel.media_controls.set_hexpand(True)
    grid_add(lower_grid, panel.media_controls, span=5)

    sliders = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10), "quick-slider-card")
    panel.scales, panel.scale_values, panel.mute_buttons = {}, {}, {}
    _make_slider(panel, sliders, "volume", tr("Volume", "音量"), "audio-volume-high-symbolic",
                 "@DEFAULT_AUDIO_SINK@", lambda: panel.select_control_tab("sound"))
    _make_slider(panel, sliders, "brightness", tr("Brightness", "亮度"), "display-brightness-symbolic",
                 details=lambda: panel.select_control_tab("displays"))
    panel.brightness_summary = pack(sliders, panel.compact_label())
    grid_add(lower_grid, sliders, span=3)

    _build_more_controls(panel, body)
    _build_footer_dock(panel, body)
    return body
