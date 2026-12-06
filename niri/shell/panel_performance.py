"""Performance & hardware tuning page: power profiles, CPU/sched_ext, GPU sensors, ZRAM, and EarlyOOM.

Live controls and telemetry for CPU frequency/EPP, GPU DRM/hwmon sensors, ZRAM,
EarlyOOM, sched_ext, Intel Arc xe driver guards, and structured config editors
routing edits through DiffSheet -> config_files_backend.save_config().
"""
from __future__ import annotations

import logging
import os
from pathlib import Path
import subprocess

import gi
gi.require_version("GdkPixbuf", "2.0")
gi.require_version("Gtk", "3.0")
from gi.repository import GdkPixbuf, Gio, GLib, Gtk

from _panel_perf_gpu import _PerfGpuMixin
from _panel_perf_rules import _PerfRulesMixin
from _panel_runtime import (
    AsyncGate,
    clear_container,
    copy_to_clipboard,
    set_combo_choices,
    set_widgets_sensitive,
    snapshot_changed,
    widget_alive,
)
import config_files_backend as cfg_backend
import config_structured
from control_widgets import card_grid, data_row, grid_add, pack, setting_row, status_badge, style, wrap_label
import gpu_routing_backend as gpu_routing
from i18n import tr
import live_probe
from omni_ui import (
    PerformanceQuickStrip,
    SubtabBar,
    bento_card,
    omni_action_grid,
    omni_combo,
    omni_slider,
    omni_switch,
    run_terminal_command,
)
import panel_configs
import performance_backend as perf_backend
import polkit_helper
import system_tweaks_backend as tweaks

_LOG = logging.getLogger(__name__)


def _app_icon_widget(icon_name: str, size: int = 22) -> Gtk.Image:
    """Create a scaled Gtk.Image from a desktop icon name or absolute path."""
    if icon_name and os.path.isabs(icon_name) and os.path.isfile(icon_name):
        try:
            pb = GdkPixbuf.Pixbuf.new_from_file_at_scale(icon_name, size, size, True)
            return Gtk.Image.new_from_pixbuf(pb)
        except (GLib.Error, OSError) as exc:
            _LOG.debug("Could not load icon file %s: %s", icon_name, exc)
    img = Gtk.Image.new_from_icon_name(icon_name or "application-x-executable", Gtk.IconSize.LARGE_TOOLBAR)
    img.set_pixel_size(size)
    return img


def _read_live_zram_algorithm(st: dict, *, comp_path: Path | None = None) -> str:
    """Resolve active ZRAM compression algorithm from state dict or sysfs ``comp_algorithm``."""
    algo = str(st.get("zram_algorithm") or "").strip()
    if algo:
        return algo
    target = Path(comp_path) if comp_path is not None else Path("/sys/block/zram0/comp_algorithm")
    try:
        raw = target.read_text(encoding="utf-8").strip()
        for tok in raw.split():
            if tok.startswith("[") and tok.endswith("]"):
                return tok[1:-1]
        if raw:
            return raw.split()[0]
    except OSError:
        pass
    return ""


def _set_entry_if_unfocused(entry: Gtk.Entry, value: str) -> None:
    if not entry.has_focus() and entry.get_text() != value:
        entry.set_text(value)


class PerformancePage(_PerfGpuMixin, _PerfRulesMixin, Gtk.Box):
    SUBTABS = (
        ("profiles", "Power Profiles", "性能档位与切换"),
        ("cpu", "CPU & sched_ext", "CPU 与调度器"),
        ("gpu", "GPU & Thermal", "显卡与散热"),
        ("memory", "Memory & Kernel", "ZRAM 与内存保护"),
    )

    def __init__(self, panel):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self.panel = panel
        wide = getattr(panel, "panel_width", 1200) >= 1020
        self._refresh_gate = AsyncGate()
        self._gpu_gate = AsyncGate()
        self._rules_gate = AsyncGate()
        self._zram_restart_busy = False
        self._eo_restart_busy = False
        self._gpu_reset_busy = False
        self._perf_rules_busy = False
        self._waydroid_switch_busy = False
        self._zram_orig_text = ""
        self._zram_extra: dict = {}
        self._earlyoom_orig_text = ""
        self._earlyoom_avoid: list[str] = []
        self._earlyoom_prefer: list[str] = []
        self._earlyoom_extra_args: list[str] = []
        self._earlyoom_avoid_anchored = True
        self._earlyoom_prefer_anchored = True
        self._gpu_routing_data: dict = {
            "gpus": [],
            "has_multi_gpu": False,
            "igpu": None,
            "dgpu": None,
            "apps": [],
            "custom_count": 0,
            "stale_waydroid_overrides": [],
            "waydroid": {"installed": False},
            "gpu_run_path": str(gpu_routing.default_gpu_run_path()),
        }
        self._gpu_filter_custom = False
        self._gpu_show_all_apps = False
        self._populating_gpu_apps = False
        self._perf_rules_data: dict = {"rules": [], "running": [], "installed": [], "active_matches": []}
        self._perf_rules_tab: str = "rules"
        self._perf_rules_show_all: bool = False
        self._populating_perf_rules: bool = False
        self._waydroid_monitors: list[Gio.FileMonitor] = []
        self._waydroid_monitor_timer: int | None = None
        self._waydroid_igpu_btn: Gtk.Button | None = None
        self._waydroid_dgpu_btn: Gtk.Button | None = None
        self._waydroid_copy_btn: Gtk.Button | None = None
        self._waydroid_verify_btn: Gtk.Button | None = None
        self.connect("destroy", self._cleanup_waydroid_monitors)

        self.perf_strip = pack(self, PerformanceQuickStrip(panel))
        self.subtabs = SubtabBar(self.SUBTABS, self._on_subtab)
        pack(self, self.subtabs)

        self.stack = Gtk.Stack()
        self.stack.set_hhomogeneous(False)
        self.stack.set_vhomogeneous(False)
        self.stack.set_transition_type(Gtk.StackTransitionType.CROSSFADE)
        self.stack.set_transition_duration(120)

        self.stack.add_named(self._build_profiles(wide), "profiles")
        self.stack.add_named(self._build_cpu(wide), "cpu")
        self.stack.add_named(self._build_gpu(wide), "gpu")
        self.stack.add_named(self._build_memory(wide), "memory")
        pack(self, self.stack, True)

    def suspend(self) -> None:
        self._refresh_gate.invalidate()
        self._gpu_gate.invalidate()
        self._rules_gate.invalidate()
        if self._waydroid_monitor_timer is not None:
            GLib.source_remove(self._waydroid_monitor_timer)
            self._waydroid_monitor_timer = None

    def _build_profiles(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))

        hw_card = bento_card(
            tr("POWER & SUBSYSTEM STATUS", "当前性能与子系统状态"),
            tr("Live state of power-profiles-daemon, GameMode, VRR, PipeWire quantum, and SwayNC DND",
               "读取 power-profiles-daemon、GameMode、VRR、PipeWire 缓冲与 SwayNC 勿扰状态"),
            icon_name="power-profile-performance-symbolic", live=True, panel=self.panel,
        )
        self.hw_rows = pack(hw_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        ref_btn = style(Gtk.Button(label=tr("Refresh status", "刷新状态")), "small-button")
        ref_btn.connect("clicked", lambda _: self.refresh())
        pack(hw_card, ref_btn)
        grid_add(grid, hw_card)

        auto_card = bento_card(
            tr("AUTOMATIC PER-APP SCHEDULING", "按运行中应用自动切换调度"),
            tr("Switches to an app's assigned mode only while selected apps are running; switching windows never flaps",
               "仅当下方筛选器中的已选应用处于运行状态时自动切档，切窗不来回抖动，全部退出后恢复基础档位"),
            icon_name="preferences-system-time-symbolic", live=True,
            panel=self.panel, config_id="niri.games", page_key="performance",
        )
        pack(auto_card, omni_switch(
            self.panel, "perf.auto_dynamic",
            tr("Auto-switch for selected running apps", "仅在已选应用运行时自动切换调度策略"),
            tr("Monitors open Niri windows with 2s enter / 4s exit hysteresis; unselected apps never trigger switches",
               "监听 Niri 运行中窗口（2 秒进入 / 4 秒退回防抖），未选中的应用不会触发自动切档"),
            on_change=lambda _v: self.refresh(),
        )[0])
        pack(auto_card, omni_combo(
            self.panel, "perf.work_mode",
            tr("Baseline mode when no selected app is running", "无已选应用运行时的默认基础档位"),
            [
                ("eco", tr("Power Saver", "节能模式")),
                ("balanced", tr("Balanced (Recommended)", "平衡模式（推荐）")),
                ("performance", tr("Performance", "高性能")),
            ],
            on_change=lambda _v: self.refresh(),
        )[0])
        pack(auto_card, omni_switch(
            self.panel, "perf.gaming_vrr",
            tr("Enable on-demand VRR in Gaming mode", "游戏模式启用 Niri 按需 VRR"),
            tr("Matches rule #1 in conf/window-rules-games.kdl and toggles output VRR on demand",
               "同步 conf/window-rules-games.kdl 首条规则并按需启用显示器 VRR"),
        )[0])
        pack(auto_card, omni_switch(
            self.panel, "perf.gaming_low_latency_audio",
            tr("Low-latency PipeWire quantum in Gaming / Performance", "游戏与高性能模式启用低延迟音频缓冲"),
            tr("Sets PipeWire quantum to 256 (Gaming) or 512 (Performance) and restores your baseline on exit",
               "游戏模式设为 256 帧、高性能模式设为 512 帧，退出后恢复原基线配置"),
        )[0])
        pack(auto_card, omni_switch(
            self.panel, "perf.gaming_auto_dnd",
            tr("Enable Do Not Disturb in Gaming mode", "游戏模式自动开启通知勿扰"),
            tr("Restores your previous SwayNC DND state when exiting a game",
               "退出游戏后自动还原先前的 SwayNC 勿扰状态"),
        )[0])
        pack(auto_card, omni_switch(
            self.panel, "perf.gaming_mute_wallpaper",
            tr("Auto-mute wallpaper when a game window is focused", "切到前台游戏窗口时自动静音壁纸"),
            tr("Mutes live/video wallpaper audio while a game is in focus and restores it shortly after switching away",
               "前台聚焦游戏窗口时自动静音动态/视频壁纸声音，切出窗口后短暂延迟自动恢复"),
        )[0])
        pack(auto_card, omni_switch(
            self.panel, "perf.gaming_pause_wallpaper",
            tr("Pause video wallpaper in Gaming or Power Saver mode", "游戏或节能模式下暂停动态视频壁纸"),
            tr("Pauses wallpaper automatically in Gaming/Eco mode; manually paused wallpapers stay paused on exit",
               "游戏或节能模式下自动暂停壁纸，退出时不会恢复你手动暂停的壁纸"),
        )[0])
        grid_add(grid, auto_card)

        self.perf_filter_card = self._build_perf_filter_card()
        grid_add(grid, self.perf_filter_card, full_width=True)
        return page

    def _build_perf_filter_card(self) -> Gtk.Box:
        card = bento_card(
            tr("APPLICATION SCHEDULING FILTER (RUNNING-APP RULES)", "应用调度筛选器（指定应用与目标策略）"),
            tr("Only selected apps in this filter trigger auto-switching while running; assign any game or work app to Eco, Balanced, Performance, or Gaming",
               "只有加入下方筛选器且正在运行的应用才会触发自动切档；可为任意游戏或生产力软件单独指定节能、平衡、高性能或游戏模式"),
            icon_name="view-list-symbolic", live=True, panel=self.panel,
        )
        fbar = pack(card, Gtk.Box(spacing=8))
        self.perf_rule_search = pack(fbar, Gtk.SearchEntry(), True)
        self.perf_rule_search.set_placeholder_text(tr("Search rules, running windows, or installed apps…", "搜索规则、运行窗口或已安装软件…"))
        self.perf_rule_search.connect("search-changed", lambda _e: self._rebuild_perf_rule_rows())

        self.perf_tab_rules_btn = style(Gtk.ToggleButton(label=tr("Selected (0)", "已选规则（0）")), "small-button")
        self.perf_tab_rules_btn.set_active(True)
        self.perf_tab_rules_btn.connect("toggled", self._on_perf_rule_tab_toggled, "rules")
        pack(fbar, self.perf_tab_rules_btn)

        self.perf_tab_running_btn = style(Gtk.ToggleButton(label=tr("Running (0)", "当前运行（0）")), "small-button")
        self.perf_tab_running_btn.connect("toggled", self._on_perf_rule_tab_toggled, "running")
        pack(fbar, self.perf_tab_running_btn)

        self.perf_tab_installed_btn = style(Gtk.ToggleButton(label=tr("Installed", "已安装软件")), "small-button")
        self.perf_tab_installed_btn.connect("toggled", self._on_perf_rule_tab_toggled, "installed")
        pack(fbar, self.perf_tab_installed_btn)

        perf_ref_btn = style(Gtk.Button(label=tr("Refresh", "刷新")), "small-button")
        perf_ref_btn.connect("clicked", lambda _: self.refresh_perf_rules())
        pack(fbar, perf_ref_btn)

        self.perf_rules_clear_btn = style(Gtk.Button(label=tr("Clear all", "清空规则")), "small-button")
        self.perf_rules_clear_btn.set_sensitive(False)
        self.perf_rules_clear_btn.connect("clicked", lambda _: self._clear_all_perf_rules())
        pack(fbar, self.perf_rules_clear_btn)

        self.perf_rule_scroll = Gtk.ScrolledWindow()
        self.perf_rule_scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        self.perf_rule_scroll.set_min_content_height(200)
        self.perf_rule_scroll.set_max_content_height(340)
        self.perf_rule_scroll.set_propagate_natural_height(False)
        self.perf_rule_rows = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        self.perf_rule_scroll.add(self.perf_rule_rows)
        pack(card, self.perf_rule_scroll)

        self.perf_rule_footer = pack(card, Gtk.Box(spacing=8))

        custom_row = pack(card, Gtk.Box(spacing=6))
        self.perf_custom_match = pack(custom_row, Gtk.Entry(), True)
        self.perf_custom_match.set_placeholder_text(tr("app_id or process (e.g. blender, gamescope, cargo)", "app_id 或进程名（如 blender / gamescope / cargo）"))
        self.perf_custom_title = pack(custom_row, Gtk.Entry(), True)
        self.perf_custom_title.set_placeholder_text(tr("Optional title keyword (e.g. AzurPromilia)", "可选窗口标题关键词（如 AzurPromilia）"))
        self.perf_custom_proc = Gtk.CheckButton(label=tr("Background process", "含后台进程"))
        self.perf_custom_proc.set_tooltip_text(tr("Also match headless/CLI processes by /proc/<pid>/comm", "同时按进程名匹配无窗口的后台/命令行程序"))
        pack(custom_row, self.perf_custom_proc)
        self.perf_custom_mode = Gtk.ComboBoxText()
        for mid, mlbl in self._perf_target_mode_choices(include_off=False):
            self.perf_custom_mode.append(mid, mlbl)
        self.perf_custom_mode.set_active_id("performance")
        pack(custom_row, self.perf_custom_mode)
        add_btn = style(Gtk.Button(label=tr("Add rule", "添加规则")), "accent-button")
        add_btn.connect("clicked", lambda _: self._add_custom_perf_rule())
        self._perf_custom_add_btn = pack(custom_row, add_btn)

        pack(card, wrap_label(
            tr("Alt-Tabbing to other windows never drops the active mode while a selected app stays open. When multiple selected apps run together, the highest-priority target mode applies (Gaming > Performance > Balanced > Power Saver).",
               "只要已选应用仍在运行，切窗到浏览器或终端不会回退档位；多个已选应用同时运行时自动采用最高优先级策略（游戏 > 高性能 > 平衡 > 节能）。"),
            "hint",
        ))
        return card

    def _build_cpu(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))

        cpu_card = bento_card(
            tr("CPU FREQUENCY & POWER (INTEL_PSTATE / HWP)", "处理器频率与能效（HWP）"),
            tr("Reads sysfs clock, package temperature, governor, and EPP managed by power-profiles-daemon",
               "从 sysfs 读取实时频率、封装温度、调频器及 power-profiles-daemon 管理的 EPP 策略"),
            icon_name="application-x-firmware-symbolic", live=True, panel=self.panel,
        )
        self.cpu_rows = pack(cpu_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        grid_add(grid, cpu_card)

        sched_card = bento_card(
            tr("SCHED_EXT (BPF) KERNEL SCHEDULER", "内核 sched_ext 调度器"),
            tr("Writes SCX_SCHEDULER in /etc/default/scx and restarts scx.service",
               "写入 /etc/default/scx 中的 SCX_SCHEDULER 并重启 scx.service"),
            icon_name="applications-engineering-symbolic", live=True,
            requires=("scx-scheds",), panel=self.panel, config_id="sys.scx",
        )
        self.scx_rows = pack(sched_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        scx_choices = list(live_probe.installed_scx_schedulers())
        if len(scx_choices) <= 1:
            scx_choices = [
                ("disabled", tr("Default Linux EEVDF", "内核默认 EEVDF 调度器")),
                ("scx_cosmos", tr("scx_cosmos (Balanced Desktop / Gaming)", "scx_cosmos（桌面与游戏均衡）")),
                ("scx_lavd", tr("scx_lavd (Low-Latency / Gaming)", "scx_lavd（低延迟与游戏优先）")),
                ("scx_bpfland", tr("scx_bpfland (Interactive Responsiveness)", "scx_bpfland（交互响应优先）")),
                ("scx_rusty", tr("scx_rusty (Multi-Core Throughput)", "scx_rusty（多核吞吐优先）")),
            ]
        pack(sched_card, omni_combo(
            self.panel, "perf.scx_scheduler",
            tr("Active sched_ext scheduler", "当前 sched_ext 调度器"),
            scx_choices,
            on_change=lambda _v: self.refresh(),
        )[0])
        grid_add(grid, sched_card)
        return page

    def _build_gpu(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))

        self.gpu_pref_card = bento_card(
            tr("APPLICATION GPU PREFERENCE (IGPU / DGPU)", "应用显卡分配（按软件指定核显或独显）"),
            tr("Assign individual apps to Power Saving (iGPU) or High Performance (dGPU) via XDG ~/.local/share/applications overrides",
               "像 Windows 图形设置一样为不同软件指定节能核显或高性能独显，仅写入 ~/.local/share/applications 用户覆写且不修改系统文件"),
            icon_name="video-display-symbolic", live=True, panel=self.panel,
        )
        self.gpu_topology_rows = pack(self.gpu_pref_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))

        toolbar = pack(self.gpu_pref_card, Gtk.Box(spacing=8))
        self.gpu_app_search = pack(toolbar, Gtk.SearchEntry(), True)
        self.gpu_app_search.set_placeholder_text(tr("Search applications…", "搜索已安装软件名称或标识…"))
        self.gpu_app_search.connect("search-changed", lambda _e: self._rebuild_gpu_app_rows())

        self.gpu_filter_all_btn = style(Gtk.ToggleButton(label=tr("All", "全部")), "small-button")
        self.gpu_filter_all_btn.set_active(True)
        self.gpu_filter_all_btn.connect("toggled", self._on_gpu_filter_toggled, False)
        pack(toolbar, self.gpu_filter_all_btn)

        self.gpu_filter_custom_btn = style(Gtk.ToggleButton(label=tr("Custom", "已自定义")), "small-button")
        self.gpu_filter_custom_btn.connect("toggled", self._on_gpu_filter_toggled, True)
        pack(toolbar, self.gpu_filter_custom_btn)

        gpu_ref_btn = style(Gtk.Button(label=tr("Refresh", "刷新")), "small-button")
        gpu_ref_btn.connect("clicked", lambda _: self.refresh_gpu_routing())
        pack(toolbar, gpu_ref_btn)

        self.gpu_reset_all_btn = style(Gtk.Button(label=tr("Reset all", "全部恢复默认")), "small-button")
        self.gpu_reset_all_btn.set_sensitive(False)
        self.gpu_reset_all_btn.connect("clicked", lambda _: self._reset_all_gpu_prefs())
        pack(toolbar, self.gpu_reset_all_btn)

        self.gpu_app_scroll = Gtk.ScrolledWindow()
        self.gpu_app_scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        self.gpu_app_scroll.set_min_content_height(240)
        self.gpu_app_scroll.set_max_content_height(360)
        self.gpu_app_scroll.set_propagate_natural_height(False)
        self.gpu_app_rows = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        self.gpu_app_scroll.add(self.gpu_app_rows)
        pack(self.gpu_pref_card, self.gpu_app_scroll)

        self.gpu_list_footer = pack(self.gpu_pref_card, Gtk.Box(spacing=8))
        self.waydroid_gpu_box = pack(self.gpu_pref_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        self.gpu_cli_box = pack(self.gpu_pref_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        pack(self.gpu_pref_card, wrap_label(
            tr("Changes apply the next time the app starts; already-running processes keep their current GPU until restarted.",
               "更改将在软件下次启动时生效；已在运行中的进程需重启后才会切换显卡。"),
            "hint",
        ))
        grid_add(grid, self.gpu_pref_card, full_width=True)

        gpu_card = bento_card(
            tr("DISCRETE GPU SENSORS (DRM / XE)", "独立显卡传感器（DRM / xe）"),
            tr("Reads sysfs GT clock, package/VRAM temperature, power limit, and fan RPM",
               "从 sysfs 读取核心频率、核心与显存温度、功耗上限与风扇转速"),
            icon_name="video-display-symbolic", live=True, panel=self.panel,
        )
        self.gpu_rows = pack(gpu_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        pack(gpu_card, omni_action_grid([
            (tr("Open nvtop", "打开 nvtop 显卡监控"), "system-run-symbolic",
             lambda: self.panel.launch_external(run_terminal_command(["nvtop"], title=tr("GPU Monitor (nvtop)", "显卡监控（nvtop）"))),
             ("nvtop",)),
            (tr("Open System Monitor", "打开系统监控页"), "applications-system-symbolic",
             lambda: self.panel.select_control_tab("monitor")),
        ]))
        grid_add(grid, gpu_card)

        self.xe_card = bento_card(
            tr("INTEL ARC XE DRIVER GUARDS (READ-ONLY)", "英特尔锐炫 xe 驱动稳定性配置（只读）"),
            tr("Inspects modprobe PSR disable, PCIe runtime PM udev rule, and Niri render-drm-device; edit via Configs",
               "查看 modprobe 禁用 PSR 参数、PCIe 电源管理 udev 规则与 Niri 渲染节点，修改请前往配置文件页"),
            icon_name="security-high-symbolic", live=True,
            panel=self.panel, config_id=("sys.xe", "sys.udev_arc", "niri.local"),
        )
        self.xe_rows = pack(self.xe_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        grid_add(grid, self.xe_card)
        return page

    def _build_memory(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))

        mem_card = bento_card(
            tr("ZRAM, EARLYOOM & VM.SWAPPINESS", "ZRAM 压缩内存与 EarlyOOM"),
            tr("Applies sysctl vm.swappiness and earlyoom.service; persists to /etc/sysctl.d/99-selandia-zram.conf",
               "控制内核 vm.swappiness 与 earlyoom.service，持久化写入 /etc/sysctl.d/99-selandia-zram.conf"),
            icon_name="drive-harddisk-symbolic", live=True,
            panel=self.panel, config_id=("sys.sysctl_zram", "sys.earlyoom"),
        )
        self.mem_rows = pack(mem_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        pack(mem_card, omni_switch(
            self.panel, "perf.earlyoom_enabled",
            tr("EarlyOOM memory protection daemon", "启用 EarlyOOM 内存溢出保护"),
            tr("Starts or stops earlyoom.service via Polkit", "通过 Polkit 控制 earlyoom.service 启停"),
            on_change=lambda _v: self.refresh(),
        )[0])
        pack(mem_card, omni_slider(
            self.panel, "perf.swappiness",
            tr("vm.swappiness (180 recommended for zstd ZRAM)", "实时 vm.swappiness（ZRAM 推荐值 180）"),
            10, 200, 10,
            on_change=lambda _v: self.refresh(),
        )[0])
        self.persist_swap_chk = Gtk.CheckButton.new_with_label(
            tr("Persist vm.swappiness across reboot (/etc/sysctl.d/99-selandia-zram.conf)",
               "重启后保留 vm.swappiness（写入 /etc/sysctl.d/99-selandia-zram.conf）")
        )
        self.persist_swap_chk.set_active(tweaks.get_swappiness_persist())
        self.persist_swap_chk.connect("toggled", lambda c: tweaks.set_swappiness_persist(c.get_active()))
        pack(mem_card, self.persist_swap_chk)
        grid_add(grid, mem_card, full_width=True)

        self.zram_card = self._build_zram_card()
        grid_add(grid, self.zram_card)
        self.earlyoom_card = self._build_earlyoom_card()
        grid_add(grid, self.earlyoom_card)
        return page

    def _build_zram_card(self) -> Gtk.Box:
        card = bento_card(
            tr("ZRAM GENERATOR (/etc/systemd/zram-generator.conf)", "ZRAM 交换盘配置（zram-generator.conf）"),
            tr("Edits swap size, compression algorithm, and priority with diff review before Polkit save",
               "编辑压缩交换盘容量、算法与优先级，保存前预览差异并通过 Polkit 写入"),
            icon_name="drive-harddisk-symbolic", live=True,
            panel=self.panel, config_id="sys.zram",
        )
        self.zram_live_rows = pack(card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4))
        self.zram_size_entry = Gtk.Entry()
        self.zram_size_entry.set_placeholder_text("16384 / ram / 2")
        self.zram_size_entry.set_width_chars(14)
        pack(card, setting_row(
            tr("ZRAM size (MiB or expression)", "ZRAM 容量（MiB 或表达式）"),
            self.zram_size_entry,
            tr("e.g. 16384 or ram / 2", "例如 16384 或 ram / 2"),
        ))

        self.zram_algo_combo = Gtk.ComboBoxText()
        for algo in ("zstd", "lz4", "lzo-rle"):
            self.zram_algo_combo.append(algo, algo)
        self.zram_algo_combo.set_active_id("zstd")
        pack(card, setting_row(tr("Compression algorithm", "压缩算法"), self.zram_algo_combo))

        self.zram_prio_spin = Gtk.SpinButton.new_with_range(1, 32767, 10)
        self.zram_prio_spin.set_value(100)
        pack(card, setting_row(tr("Swap priority", "交换区优先级"), self.zram_prio_spin))

        self.zram_fs_combo = Gtk.ComboBoxText()
        self.zram_fs_combo.append("swap", "swap")
        self.zram_fs_combo.set_active_id("swap")
        pack(card, setting_row(tr("Filesystem type", "文件系统类型"), self.zram_fs_combo))

        zram_btns = pack(card, Gtk.Box(spacing=8))
        zram_save = style(Gtk.Button(label=tr("Review Diff & Save", "对比差异并保存")), "accent-button")
        zram_save.get_style_context().add_class("small-button")
        zram_save.connect("clicked", lambda _: self._save_zram_structured())
        pack(zram_btns, zram_save)

        self.zram_apply_now_btn = style(Gtk.Button(label=tr("Apply now (restart zram0)", "立即重载 zram0")), "small-button")
        self.zram_apply_now_btn.set_sensitive(False)
        self.zram_apply_now_btn.connect("clicked", lambda _: self._restart_zram_now())
        pack(zram_btns, self.zram_apply_now_btn)
        return card

    def _build_earlyoom_card(self) -> Gtk.Box:
        card = bento_card(
            tr("EARLYOOM POLICY (/etc/default/earlyoom)", "EarlyOOM 策略配置（/etc/default/earlyoom）"),
            tr("Edits memory/swap thresholds and --avoid / --prefer process match patterns",
               "编辑内存与交换空间触发阈值，以及 --avoid 免杀与 --prefer 优先清理进程规则"),
            icon_name="security-high-symbolic", live=True,
            requires=("earlyoom",), panel=self.panel, config_id="sys.earlyoom",
        )
        self.earlyoom_status_rows = pack(card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4))

        m_box = Gtk.Box(spacing=6)
        self.eo_mem_warn = Gtk.Entry()
        self.eo_mem_warn.set_width_chars(5)
        self.eo_mem_kill = Gtk.Entry()
        self.eo_mem_kill.set_width_chars(5)
        pack(m_box, self.eo_mem_warn)
        pack(m_box, Gtk.Label(label=","))
        pack(m_box, self.eo_mem_kill)
        pack(card, setting_row(tr("Memory warn,kill (%)", "物理内存预警/强杀（%）"), m_box))

        s_box = Gtk.Box(spacing=6)
        self.eo_swap_warn = Gtk.Entry()
        self.eo_swap_warn.set_width_chars(5)
        self.eo_swap_kill = Gtk.Entry()
        self.eo_swap_kill.set_width_chars(5)
        pack(s_box, self.eo_swap_warn)
        pack(s_box, Gtk.Label(label=","))
        pack(s_box, self.eo_swap_kill)
        pack(card, setting_row(tr("Swap warn,kill (%)", "交换空间预警/强杀（%）"), s_box))

        self.eo_interval_spin = Gtk.SpinButton.new_with_range(0, 86400, 60)
        self.eo_interval_spin.set_value(3600)
        pack(card, setting_row(tr("Report interval (-r, sec)", "状态报告周期（秒）"), self.eo_interval_spin))

        self.avoid_flow, self.avoid_add_entry = self._build_chip_editor(
            card,
            tr("Protected processes (--avoid)", "受保护免杀进程（--avoid）"),
            tr("Add process name…", "添加免杀进程名…"),
            "avoid",
        )
        self.prefer_flow, self.prefer_add_entry = self._build_chip_editor(
            card,
            tr("Preferred targets (--prefer)", "优先回收进程（--prefer）"),
            tr("Add target process…", "添加优先回收进程名…"),
            "prefer",
        )

        eo_btns = pack(card, Gtk.Box(spacing=8))
        eo_save = style(Gtk.Button(label=tr("Review Diff & Save", "对比差异并保存")), "accent-button")
        eo_save.get_style_context().add_class("small-button")
        eo_save.connect("clicked", lambda _: self._save_earlyoom_structured())
        pack(eo_btns, eo_save)

        self.eo_restart_btn = style(Gtk.Button(label=tr("Restart earlyoom", "重启 earlyoom")), "small-button")
        self.eo_restart_btn.connect("clicked", lambda _: self._restart_earlyoom())
        pack(eo_btns, self.eo_restart_btn)
        return card

    def _build_chip_editor(self, parent: Gtk.Box, heading: str, placeholder: str, kind: str) -> tuple[Gtk.FlowBox, Gtk.Entry]:
        pack(parent, wrap_label(heading, "control-label"))
        flow = Gtk.FlowBox()
        flow.set_selection_mode(Gtk.SelectionMode.NONE)
        flow.set_column_spacing(4)
        flow.set_row_spacing(4)
        pack(parent, flow)
        add_row = pack(parent, Gtk.Box(spacing=6))
        entry = pack(add_row, Gtk.Entry(), True)
        entry.set_placeholder_text(placeholder)
        entry.connect("activate", lambda _: self._add_earlyoom_chip(kind))
        add_btn = style(Gtk.Button(label=tr("Add", "添加")), "small-button")
        add_btn.connect("clicked", lambda _: self._add_earlyoom_chip(kind))
        pack(add_row, add_btn)
        return flow, entry

    def _rebuild_earlyoom_chips(self) -> None:
        for flow, items, kind in (
            (self.avoid_flow, self._earlyoom_avoid, "avoid"),
            (self.prefer_flow, self._earlyoom_prefer, "prefer"),
        ):
            if not snapshot_changed(flow, tuple(items)):
                continue
            clear_container(flow)
            for name in items:
                btn = style(Gtk.Button(label=f"{name} ×"), "prov-action")
                btn.set_tooltip_text(tr(f"Remove {name}", f"移除 {name}"))
                btn.connect("clicked", lambda _b, n=name, k=kind: self._remove_earlyoom_chip(k, n))
                flow.add(btn)
            flow.show_all()

    def _add_earlyoom_chip(self, kind: str) -> None:
        entry = self.avoid_add_entry if kind == "avoid" else self.prefer_add_entry
        target = self._earlyoom_avoid if kind == "avoid" else self._earlyoom_prefer
        val = entry.get_text().strip()
        if val and val not in target:
            target.append(val)
            entry.set_text("")
            self._rebuild_earlyoom_chips()

    def _remove_earlyoom_chip(self, kind: str, name: str) -> None:
        target = self._earlyoom_avoid if kind == "avoid" else self._earlyoom_prefer
        if name in target:
            target.remove(name)
            self._rebuild_earlyoom_chips()

    def _save_zram_structured(self) -> None:
        data = {
            "zram_size": self.zram_size_entry.get_text().strip() or "16384",
            "compression_algorithm": self.zram_algo_combo.get_active_id() or "zstd",
            "swap_priority": self.zram_prio_spin.get_value_as_int(),
            "fs_type": self.zram_fs_combo.get_active_id() or "swap",
            "extra": self._zram_extra,
        }
        rendered = config_structured.zram_render(data, orig_text=self._zram_orig_text)
        panel_configs.open_config(self.panel, "sys.zram", show_diff=True, proposed_text=rendered)

    def _restart_zram_now(self) -> None:
        if self._zram_restart_busy:
            return
        self._zram_restart_busy = True
        set_widgets_sensitive((self.zram_apply_now_btn,), False)
        fs_type = self.zram_fs_combo.get_active_id() or "swap"
        unit = "dev-zram0.swap" if fs_type == "swap" else "systemd-zram-setup@zram0.service"

        def op():
            reload_fn = getattr(polkit_helper, "daemon_reload", None)
            if callable(reload_fn):
                reload_fn()
            return polkit_helper.systemctl_system("restart", unit)

        def done(_res):
            self._zram_restart_busy = False
            set_widgets_sensitive((self.zram_apply_now_btn,), True)
            self.panel.feedback(tr("ZRAM device restarted", "ZRAM 压缩交换盘已重启生效"))
            self.refresh()

        def failed(err):
            self._zram_restart_busy = False
            set_widgets_sensitive((self.zram_apply_now_btn,), True)
            self.panel.feedback(str(err), True)

        self.panel.work(op, done, failed, commit=True)

    def _save_earlyoom_structured(self) -> None:
        mem_warn = self.eo_mem_warn.get_text().strip()
        mem_kill = self.eo_mem_kill.get_text().strip()
        swap_warn = self.eo_swap_warn.get_text().strip()
        swap_kill = self.eo_swap_kill.get_text().strip()
        for label_en, label_zh, warn_s, kill_s in (
            ("Memory", "内存", mem_warn, mem_kill),
            ("Swap", "交换空间", swap_warn, swap_kill),
        ):
            if kill_s and not warn_s:
                self.panel.feedback(
                    tr(f"{label_en} kill threshold requires a warn threshold",
                       f"{label_zh}强杀阈值必须同时填写预警阈值"),
                    True,
                )
                return
            for raw in (warn_s, kill_s):
                if raw:
                    try:
                        num = float(raw)
                    except ValueError:
                        self.panel.feedback(
                            tr(f"Invalid {label_en.lower()} threshold: {raw}", f"{label_zh}阈值无效：{raw}"),
                            True,
                        )
                        return
                    if not (0.0 <= num <= 100.0):
                        self.panel.feedback(
                            tr(f"{label_en} threshold must be 0–100%", f"{label_zh}阈值必须在 0–100% 范围内"),
                            True,
                        )
                        return
            if warn_s and kill_s and float(kill_s) > float(warn_s):
                self.panel.feedback(
                    tr(f"{label_en} kill threshold ({kill_s}%) cannot exceed warn threshold ({warn_s}%)",
                       f"{label_zh}强杀阈值（{kill_s}%）不能高于预警阈值（{warn_s}%）"),
                    True,
                )
                return
        data = {
            "mem_warn": mem_warn,
            "mem_kill": mem_kill,
            "swap_warn": swap_warn,
            "swap_kill": swap_kill,
            "report_interval": self.eo_interval_spin.get_value_as_int(),
            "avoid": list(self._earlyoom_avoid),
            "avoid_anchored": self._earlyoom_avoid_anchored,
            "prefer": list(self._earlyoom_prefer),
            "prefer_anchored": self._earlyoom_prefer_anchored,
            "extra_args": list(self._earlyoom_extra_args),
        }
        rendered = config_structured.earlyoom_render(data, orig_text=self._earlyoom_orig_text)
        panel_configs.open_config(self.panel, "sys.earlyoom", show_diff=True, proposed_text=rendered)

    def _restart_earlyoom(self) -> None:
        if self._eo_restart_busy:
            return
        self._eo_restart_busy = True
        set_widgets_sensitive((self.eo_restart_btn,), False)

        def done(_res):
            self._eo_restart_busy = False
            set_widgets_sensitive((self.eo_restart_btn,), True)
            self.panel.feedback(tr("earlyoom.service restarted", "earlyoom.service 已重启"))
            self.refresh()

        def failed(err):
            self._eo_restart_busy = False
            set_widgets_sensitive((self.eo_restart_btn,), True)
            self.panel.feedback(str(err), True)

        self.panel.work(
            lambda: polkit_helper.systemctl_system("restart", "earlyoom.service"),
            done,
            failed,
            commit=True,
        )

    def _copy_text(self, text: str, label: str) -> None:
        copy_to_clipboard(self.panel, text, tr("Copied: ", "已复制：") + label)

    def _on_subtab(self, key: str) -> None:
        self.stack.set_visible_child_name(key)

    def select_subtab(self, key: str | None) -> None:
        if key:
            self.subtabs.select(key, notify=True)

    def cycle_subtab(self, delta: int) -> None:
        self.subtabs.cycle(delta)

    def refresh(self) -> None:
        self.perf_strip.refresh()
        token = self._refresh_gate.next()
        gpu_token = self._gpu_gate.next()
        rules_token = self._rules_gate.next()

        def _collect():
            hw = dict(perf_backend.read_state(detailed=True) or {})
            if hw.get("zram_active") and not hw.get("zram_algorithm"):
                hw["zram_algorithm"] = _read_live_zram_algorithm(hw)
            arc = config_structured.intel_arc_guard_state()
            zram_raw = cfg_backend.read_config("sys.zram").get("content", "")
            zram = config_structured.zram_live_state(zram_raw)
            eo_raw = cfg_backend.read_config("sys.earlyoom").get("content", "")
            eo = config_structured.earlyoom_live_state(eo_raw)
            routing = gpu_routing.read_routing_summary()
            perf_rules = perf_backend.list_selectable_apps(installed_apps=routing.get("apps"))
            return {
                "hw": hw, "arc": arc, "zram": zram, "zram_raw": zram_raw,
                "eo": eo, "eo_raw": eo_raw, "routing": routing, "perf_rules": perf_rules,
            }

        def _done(bundle: dict) -> None:
            if not widget_alive(self, self.panel):
                return
            if self._refresh_gate.is_current(token):
                self._render_hw(bundle.get("hw") or {})
                self._render_arc_guard(bundle.get("arc") or {})
                self._render_zram(bundle.get("zram") or {}, bundle.get("zram_raw", ""))
                self._render_earlyoom(bundle.get("eo") or {}, bundle.get("eo_raw", ""))
            if self._rules_gate.is_current(rules_token):
                self._render_perf_rules(bundle.get("perf_rules") or {})
            if self._gpu_gate.is_current(gpu_token):
                self._render_gpu_routing(bundle.get("routing") or {})

        self.panel.work(
            _collect,
            _done,
            lambda err: self.panel.feedback(str(err), True) if self._refresh_gate.is_current(token) else None,
        )

    def _fill_rows(
        self,
        container: Gtk.Box,
        rows: tuple[tuple[str, str, str], ...],
        *,
        extra_key: object = None,
    ) -> bool:
        if not snapshot_changed(container, (rows, extra_key)):
            return False
        clear_container(container)
        for k, v, kind in rows:
            pack(container, data_row(wrap_label(k, "control-label"), status_badge(v, kind)))
        container.show_all()
        return True

    def _render_all(self, bundle: dict) -> None:
        self._render_hw(bundle.get("hw") or {})
        self._render_perf_rules(bundle.get("perf_rules") or {})
        self._render_gpu_routing(bundle.get("routing") or {})
        self._render_arc_guard(bundle.get("arc") or {})
        self._render_zram(bundle.get("zram") or {}, bundle.get("zram_raw", ""))
        self._render_earlyoom(bundle.get("eo") or {}, bundle.get("eo_raw", ""))

    def _render_arc_guard(self, arc: dict) -> None:
        psr_sync = arc.get("psr_sync", "unknown")
        pcie_sync = arc.get("pcie_sync", "unknown")
        render_sync = arc.get("render_sync", "unknown")
        needs_mk = bool(arc.get("needs_mkinitcpio"))
        if psr_sync == "live":
            psr_lbl = (
                tr("Active (kernel cmdline)", "生效（内核启动参数）")
                if arc.get("psr_cmdline") and not arc.get("psr_configured")
                else tr("Active (module load)", "生效（模块加载）")
            )
        elif psr_sync == "reboot":
            psr_lbl = (
                tr("Run mkinitcpio & reboot", "需先重建 initramfs 再重启")
                if needs_mk
                else tr("Reboot required", "需重启生效")
            )
        else:
            psr_lbl = tr("Check config", "请检查配置")
        pcie_lbl = f"power={arc.get('power_control') or '?'} · d3cold={arc.get('d3cold_allowed') or '?'}"
        render_dev = arc.get("render_drm_device") or ""
        render_lbl = render_dev.rsplit("/", 1)[-1] if render_dev else "—"
        xe_cmdline = arc.get("xe_cmdline") or ()
        cmd_lbl = " ".join(xe_cmdline) if xe_cmdline else tr("None (modprobe)", "无（由 modprobe 管理）")
        slot_suffix = f" ({arc['pci_slot']})" if arc.get("pci_slot") else ""
        rows: list[tuple[str, str, str]] = [
            (tr("Xe PSR disable (enable_psr=0)", "xe/PSR 禁用参数（enable_psr=0）"), psr_lbl,
             "ok" if psr_sync == "live" else "warn"),
            (tr(f"PCIe runtime PM{slot_suffix}", f"PCIe 电源管理状态{slot_suffix}"), pcie_lbl,
             "ok" if pcie_sync == "live" else "warn"),
            (tr("Kernel cmdline xe.*", "内核命令行 xe 参数"), cmd_lbl, "info"),
            (tr("Niri render-drm-device", "Niri 渲染节点配置"), render_lbl,
             "ok" if render_sync == "live" else "warn"),
        ]
        if needs_mk:
            rows.append((
                tr("Early KMS initramfs (kms/modconf)", "早期 KMS 镜像（kms/modconf）"),
                tr("Run {cmd} before reboot", "修改后请先运行 {cmd} 再重启").format(cmd="sudo mkinitcpio -P"),
                "warn" if psr_sync == "reboot" else "info",
            ))
        self._fill_rows(self.xe_rows, tuple(rows))
        strips = getattr(self.xe_card, "provenance_strips", ())
        if len(strips) >= 3:
            strips[0].update_manual(
                psr_sync,
                arc.get("modprobe_path", ""),
                values_text="enable_psr=0" if (arc.get("psr_configured") or arc.get("psr_cmdline")) else "—",
                detail=arc.get("psr_detail", ""),
            )
            strips[1].update_manual(pcie_sync, arc.get("udev_path", ""), values_text=pcie_lbl)
            strips[2].update_manual(render_sync, "conf/local.kdl", line=arc.get("render_line"), values_text=render_lbl)

    def _render_zram(self, zram: dict, raw_text: str) -> None:
        self._zram_orig_text = raw_text
        disk = zram.get("disk") or {}
        self._zram_extra = dict(disk.get("extra") or {})

        live_gib = float(zram.get("live_disksize_mib") or 0) / 1024.0
        data_mib = float(zram.get("data_bytes") or 0) / (1024 * 1024)
        compr_mib = float(zram.get("compr_bytes") or 0) / (1024 * 1024)
        avail_gib = float(zram.get("mem_available_bytes") or 0) / (1024 ** 3)
        sync = zram.get("sync", "unknown")
        can_apply = bool(zram.get("can_apply_now"))
        self._fill_rows(self.zram_live_rows, (
            (tr("Live ZRAM block", "实时 ZRAM 容量与算法"),
             f"{live_gib:.1f} GiB · {zram.get('live_algo') or '—'}",
             "ok" if sync == "live" else "warn"),
            (tr("Compression usage", "压缩占用 / 原始数据"),
             f"{compr_mib:.0f} MiB / {data_mib:.0f} MiB", "info"),
            (tr("MemAvailable headroom", "可用内存余量"),
             f"{avail_gib:.1f} GiB", "ok" if can_apply else "warn"),
        ))

        _set_entry_if_unfocused(self.zram_size_entry, str(disk.get("zram_size", "16384")))
        algos = list(zram.get("available_algos") or ["zstd", "lz4", "lzo-rle"])
        disk_algo = str(disk.get("compression_algorithm") or "zstd").strip() or "zstd"
        if disk_algo not in algos:
            algos.append(disk_algo)
        if not self.zram_algo_combo.get_property("popup-shown"):
            set_combo_choices(self.zram_algo_combo, [(a, a) for a in algos], preferred=disk_algo)
        disk_fs = str(disk.get("fs_type") or "swap").strip() or "swap"
        if not self.zram_fs_combo.set_active_id(disk_fs):
            self.zram_fs_combo.append(disk_fs, disk_fs)
            self.zram_fs_combo.set_active_id(disk_fs)
        if not self.zram_prio_spin.has_focus():
            self.zram_prio_spin.set_value(int(disk.get("swap_priority", 100)))
        self.zram_apply_now_btn.set_sensitive(can_apply and not self._zram_restart_busy)

        strip = getattr(self.zram_card, "provenance_strip", None)
        if strip is not None:
            disk_mib = zram.get("disk_mib")
            disk_txt = f"{disk_mib / 1024.0:.1f} GiB" if disk_mib else disk.get("zram_size", "—")
            strip.update_manual(
                sync, "/etc/systemd/zram-generator.conf", line=2,
                values_text=tr(f"Live {live_gib:.1f} GiB · Disk {disk_txt}", f"实时 {live_gib:.1f} GiB · 磁盘 {disk_txt}"),
            )

    def _render_earlyoom(self, eo: dict, raw_text: str) -> None:
        self._earlyoom_orig_text = raw_text
        disk = eo.get("disk") or {}
        self._earlyoom_avoid = list(disk.get("avoid") or [])
        self._earlyoom_prefer = list(disk.get("prefer") or [])
        self._earlyoom_extra_args = list(disk.get("extra_args") or [])
        self._earlyoom_avoid_anchored = bool(disk.get("avoid_anchored", True))
        self._earlyoom_prefer_anchored = bool(disk.get("prefer_anchored", True))

        _set_entry_if_unfocused(self.eo_mem_warn, str(disk.get("mem_warn", "")))
        _set_entry_if_unfocused(self.eo_mem_kill, str(disk.get("mem_kill", "")))
        _set_entry_if_unfocused(self.eo_swap_warn, str(disk.get("swap_warn", "")))
        _set_entry_if_unfocused(self.eo_swap_kill, str(disk.get("swap_kill", "")))
        if not self.eo_interval_spin.has_focus():
            self.eo_interval_spin.set_value(int(disk.get("report_interval", 3600)))
        self._rebuild_earlyoom_chips()

        sync = eo.get("sync", "unknown")
        state_lbl = tr("Synced with /proc cmdline", "与运行参数完全一致") if sync == "live" else (
            tr("Drift (restart to apply)", "配置已变（需重启生效）") if sync == "drift" else tr("Not running", "未运行")
        )
        self._fill_rows(self.earlyoom_status_rows, (
            (tr("Running daemon cmdline", "守护进程实参校验"), state_lbl, "ok" if sync == "live" else "warn"),
        ))
        strip = getattr(self.earlyoom_card, "provenance_strip", None)
        if strip is not None:
            strip.update_manual(sync, "/etc/default/earlyoom", values_text=state_lbl, detail=eo.get("detail", ""))

    def _render_hw(self, st: dict) -> None:
        enabled_rules = [r for r in (st.get("app_rules") or []) if r.get("enabled", True)]
        if st.get("auto_dynamic"):
            auto_lbl = (
                tr(f"Active ({len(enabled_rules)} app rules)", f"已开启（{len(enabled_rules)} 条应用规则）")
                if enabled_rules
                else tr("Active (no apps selected)", "已开启（筛选器为空）")
            )
        else:
            auto_lbl = tr("Manual Lock", "手动锁定")
        subs = ", ".join(st.get("subsystems_applied") or []) or tr("None / Baseline", "基线就绪")
        gm_active = bool(st.get("gamemode_active"))
        gm_inst = bool(st.get("gamemode_installed"))
        mode_text = f"{st.get('glyph', '')} {st.get('label', '—')}".strip()
        self._fill_rows(self.hw_rows, (
            (tr("Active mode", "当前性能模式"), mode_text, "ok"),
            (tr("Auto switching", "自动模式切换"), auto_lbl, "ok" if st.get("auto_dynamic") else "info"),
            (tr("Baseline mode", "默认基础档位"), perf_backend.mode_meta(st.get("work_mode", "balanced"))["label"], "info"),
            (tr("Last switch reason", "最近切换原因"), st.get("reason") or tr("Manual / Startup", "初始基线"), "info"),
            (tr("Active subsystems", "联动子系统"), subs, "info"),
            (tr("GameMode daemon", "GameMode 守护"),
             tr("Active", "运行中") if gm_active else (tr("Standby", "待命") if gm_inst else tr("Not installed", "未安装")),
             "ok" if gm_active else ("info" if gm_inst else "warn")),
        ))

        cpu_freq = st.get("cpu_freq_mhz")
        cpu_avg = st.get("cpu_avg_freq_mhz")
        freq_txt = (
            f"{cpu_freq} MHz (avg {cpu_avg} MHz)" if (cpu_freq and cpu_avg is not None)
            else (f"{cpu_freq} MHz" if cpu_freq else "—")
        )
        cpu_temp = st.get("cpu_temp_c")
        temp_txt = f"{cpu_temp:.1f}°C" if cpu_temp is not None else "—"
        self._fill_rows(self.cpu_rows, (
            (tr("Processor", "处理器型号"), str(st.get("cpu_model") or "—"), "info"),
            (tr("Logical threads", "逻辑线程"), str(st.get("cpu_threads") or "—"), "info"),
            (tr("Live clock", "实时频率"), freq_txt, "ok"),
            (tr("Package temperature", "封装温度"), temp_txt, "ok" if (cpu_temp or 0) < 75 else "warn"),
            (tr("Scaling governor", "CPU 调频器"), str(st.get("governor") or "—"), "info"),
            (tr("Energy preference (EPP)", "能效偏好（EPP）"), str(st.get("epp") or "—"), "info"),
        ))

        scx_st = st.get("scx_state", "unsupported")
        scx_ops = st.get("scx_scheduler") or st.get("scx_ops") or tr("Kernel EEVDF", "内核默认 EEVDF")
        self._fill_rows(self.scx_rows, (
            (tr("Kernel sched_ext support", "内核 sched_ext 支持"),
             tr("Built-in", "内核已支持") if st.get("scx_available") else tr("Unsupported", "不支持"),
             "ok" if st.get("scx_available") else "warn"),
            (tr("Current BPF scheduler", "当前活动调度器"), f"{scx_st} · {scx_ops}", "ok" if scx_st == "enabled" else "info"),
        ))

        g_clk = (
            f"{st['gpu_freq_mhz']} / {st['gpu_max_freq_mhz']} MHz"
            if st.get("gpu_freq_mhz") is not None and st.get("gpu_max_freq_mhz") else "—"
        )
        g_temp = (
            f"Pkg {st['gpu_temp_c']:.0f}°C"
            + (f" · VRAM {st['gpu_vram_temp_c']:.0f}°C" if st.get("gpu_vram_temp_c") is not None else "")
            if st.get("gpu_temp_c") is not None else "—"
        )
        g_fan = (
            tr("0 RPM (Idle)", "0 RPM（停转）") if st.get("gpu_fan_rpm") == 0
            else (f"{st['gpu_fan_rpm']} RPM" if st.get("gpu_fan_rpm") is not None else "—")
        )
        self._fill_rows(self.gpu_rows, (
            (tr("DRM device & driver", "显卡设备与驱动"), f"{st.get('gpu_card') or '—'} ({st.get('gpu_driver') or '—'})", "ok"),
            (tr("GT frequency", "核心实时频率"), g_clk, "info"),
            (tr("GPU temperature", "核心与显存温度"), g_temp, "ok"),
            (tr("Power limit (PL)", "功耗上限"), f"{st['gpu_power_cap_w']:.0f} W" if st.get("gpu_power_cap_w") else "—", "info"),
            (tr("Cooling fans", "显卡风扇转速"), g_fan, "info"),
        ))

        if st.get("zram_active"):
            zram_algo = _read_live_zram_algorithm(st)
            zram_lbl = tr("Active ({algo})", "运行中（{algo}）").format(algo=zram_algo) if zram_algo else tr("Active", "运行中")
        else:
            zram_lbl = tr("Inactive", "未启用")
        self._fill_rows(self.mem_rows, (
            (tr("ZRAM compressed swap", "ZRAM 压缩内存"), zram_lbl, "ok" if st.get("zram_active") else "warn"),
            (tr("Live vm.swappiness", "当前 vm.swappiness"), str(st.get("swappiness") if st.get("swappiness") is not None else "—"), "info"),
            (tr("EarlyOOM service", "EarlyOOM 服务"),
             tr("Active", "运行中") if st.get("earlyoom_active") else tr("Stopped", "未运行"),
             "ok" if st.get("earlyoom_active") else "warn"),
            (tr("NVMe I/O scheduler", "NVMe 磁盘 I/O 调度"), str(st.get("nvme_scheduler") or "none"), "ok"),
        ))
