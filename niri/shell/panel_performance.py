"""Performance & hardware tuning page: power profiles, CPU/sched_ext, GPU sensors, ZRAM, and EarlyOOM.

Live controls and telemetry for CPU frequency/EPP, GPU DRM/hwmon sensors, ZRAM,
EarlyOOM, sched_ext, Intel Arc xe driver guards, and structured config editors
routing edits through DiffSheet -> config_files_backend.save_config().
"""
from __future__ import annotations

import os
from pathlib import Path
import shlex
import subprocess

import gi
gi.require_version("GdkPixbuf", "2.0")
gi.require_version("Gtk", "3.0")
from gi.repository import GdkPixbuf, Gio, GLib, Gtk

import config_files_backend as cfg_backend
import config_structured
from control_widgets import card_grid, data_row, grid_add, pack, setting_row, status_badge, style, wrap_label
import gpu_routing_backend as gpu_routing
from i18n import tr
import live_probe
from omni_ui import (
    DependencyStrip,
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


def _app_icon_widget(icon_name: str, size: int = 22) -> Gtk.Image:
    """Create a scaled Gtk.Image from a desktop icon name or absolute path."""
    if icon_name and os.path.isabs(icon_name) and os.path.isfile(icon_name):
        try:
            pb = GdkPixbuf.Pixbuf.new_from_file_at_scale(icon_name, size, size, True)
            return Gtk.Image.new_from_pixbuf(pb)
        except Exception:
            pass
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


class PerformancePage(Gtk.Box):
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

    def _build_profiles(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))

        hw_card = bento_card(tr("POWER & SUBSYSTEM STATUS", "当前性能与子系统状态"),
                             tr("Live state of power-profiles-daemon, GameMode, VRR, PipeWire quantum, and SwayNC DND",
                                "读取 power-profiles-daemon、GameMode、VRR、PipeWire 缓冲与 SwayNC 勿扰状态"),
                             icon_name="power-profile-performance-symbolic", live=True, panel=self.panel)
        self.hw_rows = pack(hw_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        ref_btn = style(Gtk.Button(label=tr("Refresh status", "刷新状态")), "small-button")
        ref_btn.connect("clicked", lambda _: self.refresh())
        pack(hw_card, ref_btn)
        grid_add(grid, hw_card)

        auto_card = bento_card(tr("AUTOMATIC PER-APP SCHEDULING", "按运行中应用自动切换调度"),
                               tr("Switches to an app's assigned mode only while selected apps are running; switching windows never flaps",
                                  "仅当下方筛选器中的已选应用处于运行状态时自动切档，切窗不来回抖动，全部退出后恢复基础档位"),
                               icon_name="preferences-system-time-symbolic", live=True,
                               panel=self.panel, config_id="niri.games", page_key="performance")
        pack(auto_card, omni_switch(
            self.panel, "perf.auto_dynamic",
            tr("Auto-switch for selected running apps", "仅在已选应用运行时自动切换调度策略"),
            tr("Monitors open Niri windows with 2s enter / 4s exit hysteresis; unselected apps never trigger switches",
               "监听 Niri 运行中窗口（2 秒进入 / 4 秒退回防抖），未选中的应用不会触发自动切档"),
            on_change=lambda _v: self.refresh(),
        )[0])
        pack(auto_card, omni_combo(self.panel, "perf.work_mode", tr("Baseline mode when no selected app is running", "无已选应用运行时的默认基础档位"), [
            ("eco", tr("Power Saver", "节能模式")),
            ("balanced", tr("Balanced (Recommended)", "平衡模式（推荐）")),
            ("performance", tr("Performance", "高性能")),
        ], on_change=lambda _v: self.refresh())[0])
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
            self.panel, "perf.gaming_pause_wallpaper",
            tr("Pause video wallpaper in Gaming or Power Saver mode", "游戏或节能模式下暂停动态视频壁纸"),
            tr("Foreground games automatically mute wallpaper audio without pausing playback",
               "前台运行游戏时已默认自动静音壁纸，仅在勾选此项时才暂停壁纸画面"),
        )[0])
        grid_add(grid, auto_card)

        self.perf_filter_card = bento_card(
            tr("APPLICATION SCHEDULING FILTER (RUNNING-APP RULES)", "应用调度筛选器（指定应用与目标策略）"),
            tr("Only selected apps in this filter trigger auto-switching while running; assign any game or work app to Eco, Balanced, Performance, or Gaming",
               "只有加入下方筛选器且正在运行的应用才会触发自动切档；可为任意游戏或生产力软件单独指定节能、平衡、高性能或游戏模式"),
            icon_name="view-list-symbolic", live=True, panel=self.panel,
        )
        fbar = pack(self.perf_filter_card, Gtk.Box(spacing=8))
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
        pack(self.perf_filter_card, self.perf_rule_scroll)

        self.perf_rule_footer = pack(self.perf_filter_card, Gtk.Box(spacing=8))

        custom_row = pack(self.perf_filter_card, Gtk.Box(spacing=6))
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
        pack(custom_row, add_btn)

        pack(self.perf_filter_card, wrap_label(
            tr("Alt-Tabbing to other windows never drops the active mode while a selected app stays open. When multiple selected apps run together, the highest-priority target mode applies (Gaming > Performance > Balanced > Power Saver).",
               "只要已选应用仍在运行，切窗到浏览器或终端不会回退档位；多个已选应用同时运行时自动采用最高优先级策略（游戏 > 高性能 > 平衡 > 节能）。"),
            "hint",
        ))
        grid_add(grid, self.perf_filter_card, full_width=True)
        return page

    def _build_cpu(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))

        cpu_card = bento_card(tr("CPU FREQUENCY & POWER (INTEL_PSTATE / HWP)", "处理器频率与能效（HWP）"),
                              tr("Reads sysfs clock, package temperature, governor, and EPP managed by power-profiles-daemon",
                                 "从 sysfs 读取实时频率、封装温度、调频器及 power-profiles-daemon 管理的 EPP 策略"),
                              icon_name="application-x-firmware-symbolic", live=True, panel=self.panel)
        self.cpu_rows = pack(cpu_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        grid_add(grid, cpu_card)

        sched_card = bento_card(tr("SCHED_EXT (BPF) KERNEL SCHEDULER", "内核 sched_ext 调度器"),
                                tr("Writes SCX_SCHEDULER in /etc/default/scx and restarts scx.service",
                                   "写入 /etc/default/scx 中的 SCX_SCHEDULER 并重启 scx.service"),
                                icon_name="applications-engineering-symbolic", live=True,
                                requires=("scx-scheds",), panel=self.panel, config_id="sys.scx")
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

        # Windows-style Per-Application GPU Preference card (XDG user .desktop overrides)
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

        gpu_card = bento_card(tr("DISCRETE GPU SENSORS (DRM / XE)", "独立显卡传感器（DRM / xe）"),
                              tr("Reads sysfs GT clock, package/VRAM temperature, power limit, and fan RPM",
                                 "从 sysfs 读取核心频率、核心与显存温度、功耗上限与风扇转速"),
                              icon_name="video-display-symbolic", live=True, panel=self.panel)
        self.gpu_rows = pack(gpu_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        pack(gpu_card, omni_action_grid([
            (tr("Open nvtop", "打开 nvtop 显卡监控"), "system-run-symbolic",
             lambda: self.panel.launch_external(run_terminal_command(["nvtop"], title=tr("GPU Monitor (nvtop)", "显卡监控（nvtop）"))),
             ("nvtop",)),
            (tr("Open System Monitor", "打开系统监控页"), "applications-system-symbolic",
             lambda: self.panel.select_control_tab("monitor")),
        ]))
        grid_add(grid, gpu_card)

        # Read-only Intel Arc xe Guard visibility card (§3.4 item 6)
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

        mem_card = bento_card(tr("ZRAM, EARLYOOM & VM.SWAPPINESS", "ZRAM 压缩内存与 EarlyOOM"),
                              tr("Applies sysctl vm.swappiness and earlyoom.service; persists to /etc/sysctl.d/99-selandia-zram.conf",
                                 "控制内核 vm.swappiness 与 earlyoom.service，持久化写入 /etc/sysctl.d/99-selandia-zram.conf"),
                              icon_name="drive-harddisk-symbolic", live=True,
                              panel=self.panel, config_id=("sys.sysctl_zram", "sys.earlyoom"))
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

        # Structured ZRAM Generator Editor (§3.4 item 4)
        self.zram_card = bento_card(
            tr("ZRAM GENERATOR (/etc/systemd/zram-generator.conf)", "ZRAM 交换盘配置（zram-generator.conf）"),
            tr("Edits swap size, compression algorithm, and priority with diff review before Polkit save",
               "编辑压缩交换盘容量、算法与优先级，保存前预览差异并通过 Polkit 写入"),
            icon_name="drive-harddisk-symbolic", live=True,
            panel=self.panel, config_id="sys.zram",
        )
        self.zram_live_rows = pack(self.zram_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4))
        self.zram_size_entry = Gtk.Entry()
        self.zram_size_entry.set_placeholder_text("16384 / ram / 2")
        self.zram_size_entry.set_width_chars(14)
        pack(self.zram_card, setting_row(
            tr("ZRAM size (MiB or expression)", "ZRAM 容量（MiB 或表达式）"),
            self.zram_size_entry,
            tr("e.g. 16384 or ram / 2", "例如 16384 或 ram / 2"),
        ))

        self.zram_algo_combo = Gtk.ComboBoxText()
        for algo in ("zstd", "lz4", "lzo-rle"):
            self.zram_algo_combo.append(algo, algo)
        self.zram_algo_combo.set_active_id("zstd")
        pack(self.zram_card, setting_row(
            tr("Compression algorithm", "压缩算法"),
            self.zram_algo_combo,
        ))

        self.zram_prio_spin = Gtk.SpinButton.new_with_range(1, 32767, 10)
        self.zram_prio_spin.set_value(100)
        pack(self.zram_card, setting_row(tr("Swap priority", "交换区优先级"), self.zram_prio_spin))

        self.zram_fs_combo = Gtk.ComboBoxText()
        self.zram_fs_combo.append("swap", "swap")
        self.zram_fs_combo.set_active_id("swap")
        pack(self.zram_card, setting_row(tr("Filesystem type", "文件系统类型"), self.zram_fs_combo))

        zram_btns = pack(self.zram_card, Gtk.Box(spacing=8))
        zram_save = style(Gtk.Button(label=tr("Review Diff & Save", "对比差异并保存")), "accent-button")
        zram_save.get_style_context().add_class("small-button")
        zram_save.connect("clicked", lambda _: self._save_zram_structured())
        pack(zram_btns, zram_save)

        self.zram_apply_now_btn = style(Gtk.Button(label=tr("Apply now (restart zram0)", "立即重载 zram0")), "small-button")
        self.zram_apply_now_btn.set_sensitive(False)
        self.zram_apply_now_btn.connect("clicked", lambda _: self._restart_zram_now())
        pack(zram_btns, self.zram_apply_now_btn)
        grid_add(grid, self.zram_card)

        # Structured EarlyOOM Editor (§3.4 item 5)
        self.earlyoom_card = bento_card(
            tr("EARLYOOM POLICY (/etc/default/earlyoom)", "EarlyOOM 策略配置（/etc/default/earlyoom）"),
            tr("Edits memory/swap thresholds and --avoid / --prefer process match patterns",
               "编辑内存与交换空间触发阈值，以及 --avoid 免杀与 --prefer 优先清理进程规则"),
            icon_name="security-high-symbolic", live=True,
            requires=("earlyoom",), panel=self.panel, config_id="sys.earlyoom",
        )
        self.earlyoom_status_rows = pack(self.earlyoom_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4))

        m_box = Gtk.Box(spacing=6)
        self.eo_mem_warn = Gtk.Entry()
        self.eo_mem_warn.set_width_chars(5)
        self.eo_mem_kill = Gtk.Entry()
        self.eo_mem_kill.set_width_chars(5)
        pack(m_box, self.eo_mem_warn)
        pack(m_box, Gtk.Label(label=","))
        pack(m_box, self.eo_mem_kill)
        pack(self.earlyoom_card, setting_row(tr("Memory warn,kill (%)", "物理内存预警/强杀（%）"), m_box))

        s_box = Gtk.Box(spacing=6)
        self.eo_swap_warn = Gtk.Entry()
        self.eo_swap_warn.set_width_chars(5)
        self.eo_swap_kill = Gtk.Entry()
        self.eo_swap_kill.set_width_chars(5)
        pack(s_box, self.eo_swap_warn)
        pack(s_box, Gtk.Label(label=","))
        pack(s_box, self.eo_swap_kill)
        pack(self.earlyoom_card, setting_row(tr("Swap warn,kill (%)", "交换空间预警/强杀（%）"), s_box))

        self.eo_interval_spin = Gtk.SpinButton.new_with_range(0, 86400, 60)
        self.eo_interval_spin.set_value(3600)
        pack(self.earlyoom_card, setting_row(tr("Report interval (-r, sec)", "状态报告周期（秒）"), self.eo_interval_spin))

        # Avoid chips
        pack(self.earlyoom_card, wrap_label(tr("Protected processes (--avoid)", "受保护免杀进程（--avoid）"), "control-label"))
        self.avoid_flow = Gtk.FlowBox()
        self.avoid_flow.set_selection_mode(Gtk.SelectionMode.NONE)
        self.avoid_flow.set_column_spacing(4)
        self.avoid_flow.set_row_spacing(4)
        pack(self.earlyoom_card, self.avoid_flow)
        avoid_add_row = pack(self.earlyoom_card, Gtk.Box(spacing=6))
        self.avoid_add_entry = pack(avoid_add_row, Gtk.Entry(), True)
        self.avoid_add_entry.set_placeholder_text(tr("Add process name…", "添加免杀进程名…"))
        avoid_add_btn = style(Gtk.Button(label=tr("Add", "添加")), "small-button")
        avoid_add_btn.connect("clicked", lambda _: self._add_earlyoom_chip("avoid"))
        pack(avoid_add_row, avoid_add_btn)

        # Prefer chips
        pack(self.earlyoom_card, wrap_label(tr("Preferred targets (--prefer)", "优先回收进程（--prefer）"), "control-label"))
        self.prefer_flow = Gtk.FlowBox()
        self.prefer_flow.set_selection_mode(Gtk.SelectionMode.NONE)
        self.prefer_flow.set_column_spacing(4)
        self.prefer_flow.set_row_spacing(4)
        pack(self.earlyoom_card, self.prefer_flow)
        prefer_add_row = pack(self.earlyoom_card, Gtk.Box(spacing=6))
        self.prefer_add_entry = pack(prefer_add_row, Gtk.Entry(), True)
        self.prefer_add_entry.set_placeholder_text(tr("Add target process…", "添加优先回收进程名…"))
        prefer_add_btn = style(Gtk.Button(label=tr("Add", "添加")), "small-button")
        prefer_add_btn.connect("clicked", lambda _: self._add_earlyoom_chip("prefer"))
        pack(prefer_add_row, prefer_add_btn)

        eo_btns = pack(self.earlyoom_card, Gtk.Box(spacing=8))
        eo_save = style(Gtk.Button(label=tr("Review Diff & Save", "对比差异并保存")), "accent-button")
        eo_save.get_style_context().add_class("small-button")
        eo_save.connect("clicked", lambda _: self._save_earlyoom_structured())
        pack(eo_btns, eo_save)

        self.eo_restart_btn = style(Gtk.Button(label=tr("Restart earlyoom", "重启 earlyoom")), "small-button")
        self.eo_restart_btn.connect("clicked", lambda _: self._restart_earlyoom())
        pack(eo_btns, self.eo_restart_btn)
        grid_add(grid, self.earlyoom_card)

        return page

    def _rebuild_earlyoom_chips(self):
        for flow, items, kind in (
            (self.avoid_flow, self._earlyoom_avoid, "avoid"),
            (self.prefer_flow, self._earlyoom_prefer, "prefer"),
        ):
            for ch in flow.get_children():
                ch.destroy()
            for name in items:
                btn = style(Gtk.Button(label=f"{name} ×"), "prov-action")
                btn.set_tooltip_text(tr(f"Remove {name}", f"移除 {name}"))
                btn.connect("clicked", lambda _b, n=name, k=kind: self._remove_earlyoom_chip(k, n))
                flow.add(btn)
            flow.show_all()

    def _add_earlyoom_chip(self, kind: str):
        entry = self.avoid_add_entry if kind == "avoid" else self.prefer_add_entry
        target = self._earlyoom_avoid if kind == "avoid" else self._earlyoom_prefer
        val = entry.get_text().strip()
        if val and val not in target:
            target.append(val)
            entry.set_text("")
            self._rebuild_earlyoom_chips()

    def _remove_earlyoom_chip(self, kind: str, name: str):
        target = self._earlyoom_avoid if kind == "avoid" else self._earlyoom_prefer
        if name in target:
            target.remove(name)
            self._rebuild_earlyoom_chips()

    def _save_zram_structured(self):
        data = {
            "zram_size": self.zram_size_entry.get_text().strip() or "16384",
            "compression_algorithm": self.zram_algo_combo.get_active_id() or "zstd",
            "swap_priority": self.zram_prio_spin.get_value_as_int(),
            "fs_type": self.zram_fs_combo.get_active_id() or "swap",
            "extra": self._zram_extra,
        }
        rendered = config_structured.zram_render(data, orig_text=self._zram_orig_text)
        panel_configs.open_config(self.panel, "sys.zram", show_diff=True, proposed_text=rendered)

    def _restart_zram_now(self):
        fs_type = self.zram_fs_combo.get_active_id() or "swap"
        unit = "dev-zram0.swap" if fs_type == "swap" else "systemd-zram-setup@zram0.service"

        def op():
            reload_fn = getattr(polkit_helper, "daemon_reload", None)
            if callable(reload_fn):
                reload_fn()
            return polkit_helper.systemctl_system("restart", unit)

        self.panel.work(
            op,
            lambda _: (self.panel.feedback(tr("ZRAM device restarted", "ZRAM 压缩交换盘已重启生效")), self.refresh()),
            lambda err: self.panel.feedback(str(err), True),
            commit=True,
        )

    def _save_earlyoom_structured(self):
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
                            tr(f"Invalid {label_en.lower()} threshold: {raw}",
                               f"{label_zh}阈值无效：{raw}"),
                            True,
                        )
                        return
                    if not (0.0 <= num <= 100.0):
                        self.panel.feedback(
                            tr(f"{label_en} threshold must be 0–100%",
                               f"{label_zh}阈值必须在 0–100% 范围内"),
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

    def _restart_earlyoom(self):
        def op():
            return polkit_helper.systemctl_system("restart", "earlyoom.service")

        self.panel.work(
            op,
            lambda _: (self.panel.feedback(tr("earlyoom.service restarted", "earlyoom.service 已重启")), self.refresh()),
            lambda err: self.panel.feedback(str(err), True),
            commit=True,
        )

    def _copy_text(self, text: str, label: str):
        self.panel.work(
            lambda: subprocess.run(
                ["wl-copy"], input=text, text=True,
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=5, check=True,
            ),
            lambda _: self.panel.feedback(tr("Copied: ", "已复制：") + label),
            lambda err: self.panel.feedback(str(err), True),
            commit=True,
        )

    def refresh_gpu_routing(self):
        self.panel.work(gpu_routing.read_routing_summary, self._render_gpu_routing)

    def _on_gpu_filter_toggled(self, btn: Gtk.ToggleButton, custom_only: bool):
        if self._populating_gpu_apps:
            return
        if not btn.get_active():
            # Keep one of the two filter buttons active at all times.
            other = self.gpu_filter_all_btn if custom_only else self.gpu_filter_custom_btn
            if not other.get_active():
                self._populating_gpu_apps = True
                btn.set_active(True)
                self._populating_gpu_apps = False
            return
        self._gpu_filter_custom = custom_only
        self._populating_gpu_apps = True
        (self.gpu_filter_all_btn if custom_only else self.gpu_filter_custom_btn).set_active(False)
        self._populating_gpu_apps = False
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
                choices.append((f"pci-{g['pci_slot']}", f"{g['name']} ({g['pci_slot']})"))
        known_ids = {cid for cid, _ in choices}
        if current_mode and current_mode not in known_ids:
            choices.append((current_mode, current_mode))
        return choices

    def _gpu_mode_label(self, mode: str) -> str:
        for cid, lbl in self._gpu_mode_choices(mode):
            if cid == mode:
                return lbl
        return mode

    def _on_app_gpu_changed(self, combo: Gtk.ComboBoxText, desktop_id: str, app_name: str):
        if self._populating_gpu_apps:
            return
        mode = combo.get_active_id() or "default"
        mode_lbl = self._gpu_mode_label(mode)

        def op():
            ok, msg = gpu_routing.set_app_gpu_preference(desktop_id, mode)
            if not ok:
                raise RuntimeError(msg)
            return gpu_routing.read_routing_summary()

        def done(summary: dict):
            self._render_gpu_routing(summary)
            self.panel.feedback(
                tr("Saved {app} → {mode} (takes effect on next launch)",
                   "已设置 {app} → {mode}（重启该软件后生效）").format(app=app_name, mode=mode_lbl)
            )

        def on_err(err):
            self._rebuild_gpu_app_rows()
            self.panel.feedback(str(err), True)

        self.panel.work(op, done, on_err, commit=True)

    def _reset_all_gpu_prefs(self):
        def op():
            _ok, count = gpu_routing.reset_all_app_preferences()
            return count, gpu_routing.read_routing_summary()

        def done(res):
            count, summary = res
            self._render_gpu_routing(summary)
            self.panel.feedback(
                tr("Reset {count} application(s) to system default GPU",
                   "已将 {count} 个应用恢复为系统默认显卡").format(count=count)
            )

        self.panel.work(op, done, lambda err: self.panel.feedback(str(err), True), commit=True)

    def _render_gpu_routing(self, data: dict):
        self._gpu_routing_data = data
        gpus = data.get("gpus") or []
        topo_rows: list[tuple[str, str, str]] = []
        for g in gpus:
            role_lbl = (
                tr("High performance (dGPU)", "高性能独显（dGPU）")
                if g["role"] == "dgpu"
                else tr("Power saving (iGPU)", "节能核显（iGPU）")
            )
            details = [g.get("driver") or "drm"]
            if g.get("render_node"):
                details.append(g["render_node"].rsplit("/", 1)[-1])
            if g.get("connected_outputs"):
                details.append(",".join(g["connected_outputs"]))
            else:
                details.append(tr("Headless", "无直连屏"))
            topo_rows.append((
                f"{role_lbl} · {g['name']}",
                " · ".join(details),
                "ok" if g.get("is_primary_display") else "info",
            ))
        if not topo_rows:
            topo_rows.append((
                tr("PCI graphics adapters", "PCI 显卡设备"),
                tr("None detected", "未检测到"),
                "warn",
            ))
        self._fill_rows(self.gpu_topology_rows, tuple(topo_rows))
        if len(gpus) == 1:
            pack(self.gpu_topology_rows, wrap_label(
                tr("Single PCI GPU detected — preferences remain ready if a second GPU is enabled.",
                   "当前仅检测到一块 PCI 显卡；启用核显或第二块显卡后即可按应用分流。"),
                "hint",
            ))
            self.gpu_topology_rows.show_all()

        custom_count = int(data.get("custom_count") or 0)
        self.gpu_filter_custom_btn.set_label(
            tr("Custom ({n})", "已自定义（{n}）").format(n=custom_count)
            if custom_count
            else tr("Custom", "已自定义")
        )
        self.gpu_reset_all_btn.set_sensitive(custom_count > 0)

        self._rebuild_gpu_app_rows()
        self._render_waydroid_gpu(data)
        self._render_gpu_cli_snippets(data)

    def _cleanup_waydroid_monitors(self, *_args):
        if self._waydroid_monitor_timer is not None:
            GLib.source_remove(self._waydroid_monitor_timer)
            self._waydroid_monitor_timer = None
        for mon in self._waydroid_monitors:
            try:
                mon.cancel()
            except Exception:
                pass
        self._waydroid_monitors.clear()

    def _ensure_waydroid_monitors(self, paths=None):
        if self._waydroid_monitors:
            return
        watch_paths = tuple(paths) if paths is not None else gpu_routing.WAYDROID_WATCH_PATHS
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

        def _on_changed(_mon, _file, _other, event_type):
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
            except Exception:
                pass

    def _on_waydroid_files_changed(self) -> bool:
        self._waydroid_monitor_timer = None
        if self.in_destruction():
            return GLib.SOURCE_REMOVE
        self.refresh_gpu_routing()
        return GLib.SOURCE_REMOVE

    def _clean_single_waydroid_override(self, desktop_id: str, app_name: str):
        def op():
            ok, msg = gpu_routing.set_app_gpu_preference(desktop_id, "default")
            if not ok:
                raise RuntimeError(msg)
            return gpu_routing.read_routing_summary()

        def done(summary: dict):
            self._render_gpu_routing(summary)
            self.panel.feedback(
                tr("Cleaned ineffective override for {app}", "已清理 {app} 的无效显卡覆写").format(app=app_name)
            )

        self.panel.work(op, done, lambda err: self.panel.feedback(str(err), True), commit=True)

    def _clean_waydroid_overrides(self):
        def op():
            _ok, cleaned = gpu_routing.cleanup_stale_waydroid_overrides()
            return cleaned, gpu_routing.read_routing_summary()

        def done(res):
            cleaned, summary = res
            self._render_gpu_routing(summary)
            self.panel.feedback(
                tr("Cleaned {count} stale Waydroid override(s)", "已清理 {count} 项无效 Waydroid 覆写").format(
                    count=len(cleaned)
                )
            )

        self.panel.work(op, done, lambda err: self.panel.feedback(str(err), True), commit=True)

    def _launch_waydroid_gpu_switch(self, target_gpu: dict):
        cmd = gpu_routing.build_waydroid_gpu_switch_command(target_gpu)
        term_argv = run_terminal_command(
            ["bash", "-lc", cmd],
            title=tr("Waydroid GPU Switch", "切换 Waydroid 显卡"),
        )
        self.panel.feedback(tr("Opened terminal to switch Waydroid GPU…", "已打开终端执行 Waydroid 显卡切换…"))

        def op():
            proc = subprocess.Popen(
                term_argv,
                start_new_session=True,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            rc = proc.wait()
            return rc, gpu_routing.read_routing_summary()

        def done(res):
            rc, summary = res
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

        self.panel.work(op, done, lambda err: self.panel.feedback(str(err), True), commit=True)

    def _rebuild_gpu_app_rows(self):
        self._populating_gpu_apps = True
        try:
            for ch in self.gpu_app_rows.get_children():
                ch.destroy()
            for ch in self.gpu_list_footer.get_children():
                ch.destroy()

            apps = list(self._gpu_routing_data.get("apps") or [])
            query = (self.gpu_app_search.get_text() or "").strip().casefold()
            filtered: list[dict] = []
            for app in apps:
                is_wd = bool(app.get("is_waydroid")) or gpu_routing.is_waydroid_desktop_entry(
                    app.get("desktop_id", ""),
                    app.get("orig_exec", ""),
                    app.get("categories") or (),
                )
                is_wd_subapp = is_wd and app.get("desktop_id", "").lower() != "waydroid.desktop"
                if self._gpu_filter_custom and app["gpu_mode"] == "default":
                    continue
                if not query and not self._gpu_filter_custom and is_wd_subapp and app["gpu_mode"] == "default":
                    continue
                if query:
                    haystack = " ".join((
                        app.get("name", ""),
                        app.get("name_en", ""),
                        app.get("desktop_id", ""),
                        app.get("orig_exec", ""),
                        " ".join(app.get("categories") or ()),
                    )).casefold()
                    if query not in haystack:
                        continue
                filtered.append(app)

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
            for app in visible:
                is_wd = bool(app.get("is_waydroid")) or gpu_routing.is_waydroid_desktop_entry(
                    app.get("desktop_id", ""),
                    app.get("orig_exec", ""),
                    app.get("categories") or (),
                )
                info_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
                info_box._row_expand = True
                pack(info_box, wrap_label(app["name"], "control-label"))

                row_children: list[Gtk.Widget] = [_app_icon_widget(app.get("icon", "")), info_box]
                if is_wd:
                    if app["gpu_mode"] != "default":
                        sub_txt = (
                            f"{app['desktop_id']} · "
                            f"{tr('Ineffective per-app wrapper (uses container GPU)', '无效按应用覆写（实际跟随容器显卡）')}"
                        )
                        pack(info_box, wrap_label(sub_txt, "hint"))
                        row_children.append(status_badge(tr("Stale override", "无效覆写"), "warn"))
                        clean_btn = style(Gtk.Button(label=tr("Clean override", "清理无效覆写")), "small-button")
                        clean_btn.set_valign(Gtk.Align.CENTER)
                        clean_btn.connect(
                            "clicked",
                            lambda _b, did=app["desktop_id"], nm=app["name"]: self._clean_single_waydroid_override(did, nm),
                        )
                        row_children.append(clean_btn)
                    else:
                        sub_txt = (
                            f"{app['desktop_id']} · "
                            f"{tr('Managed by Waydroid Container GPU below', '由下方 Waydroid 容器显卡统一管理')}"
                        )
                        pack(info_box, wrap_label(sub_txt, "hint"))
                        row_children.append(status_badge(tr("Container GPU", "容器显卡管理"), "info"))
                    pack(self.gpu_app_rows, data_row(*row_children))
                    continue

                sub_txt = app["desktop_id"]
                if app["gpu_mode"] != "default":
                    sub_txt = f"{sub_txt} · {tr('Modified', '已指定')}"
                pack(info_box, wrap_label(sub_txt, "hint"))

                combo = Gtk.ComboBoxText()
                for cid, lbl in self._gpu_mode_choices(app["gpu_mode"]):
                    combo.append(cid, lbl)
                combo.set_active_id(app["gpu_mode"])
                combo.set_valign(Gtk.Align.CENTER)
                combo.connect("changed", self._on_app_gpu_changed, app["desktop_id"], app["name"])

                if app["gpu_mode"] == "igpu":
                    row_children.append(status_badge("iGPU", "info"))
                elif app["gpu_mode"] == "dgpu":
                    row_children.append(status_badge("dGPU", "ok"))
                elif app["gpu_mode"] != "default":
                    row_children.append(status_badge(app["gpu_mode"], "info"))
                row_children.append(combo)
                pack(self.gpu_app_rows, data_row(*row_children))

            if len(filtered) > len(visible):
                pack(self.gpu_list_footer, wrap_label(
                    tr("Showing first {shown} of {total} apps — use search to filter",
                       "当前显示前 {shown} / {total} 个应用，请输入关键词快速筛选").format(
                        shown=len(visible), total=len(filtered)
                    ),
                    "hint",
                ), True)
                show_all_btn = style(Gtk.Button(label=tr("Show all ({total})", "显示全部（{total}）").format(total=len(filtered))), "small-button")

                def _expand(_btn):
                    self._gpu_show_all_apps = True
                    self._rebuild_gpu_app_rows()

                show_all_btn.connect("clicked", _expand)
                pack(self.gpu_list_footer, show_all_btn)

            self.gpu_app_rows.show_all()
            self.gpu_list_footer.show_all()
        finally:
            self._populating_gpu_apps = False

    def _render_waydroid_gpu(self, data: dict):
        for ch in self.waydroid_gpu_box.get_children():
            ch.destroy()
        self._waydroid_igpu_btn = None
        self._waydroid_dgpu_btn = None
        self._waydroid_copy_btn = None
        self._waydroid_verify_btn = None
        wd = data.get("waydroid") or {}
        if not wd.get("installed"):
            self.waydroid_gpu_box.set_visible(False)
            return

        self._ensure_waydroid_monitors()
        self.waydroid_gpu_box.set_visible(True)
        row_box = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6), "dep-row")
        head = Gtk.Box(spacing=8)
        pack(head, wrap_label(tr("Waydroid Android Container GPU", "Waydroid 安卓容器显卡"), "control-label"), True)

        matched = wd.get("gpu")
        node_short = (wd.get("drm_device") or "").rsplit("/", 1)[-1]
        mismatch = bool(wd.get("config_mismatch"))
        if matched:
            badge_txt = f"{node_short} · {matched['role'].upper()} · {matched['name']}"
            badge_kind = "warn" if mismatch else ("ok" if matched["role"] == "dgpu" else "info")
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
            a["desktop_id"]
            for a in (data.get("apps") or [])
            if (
                a.get("is_waydroid")
                or gpu_routing.is_waydroid_desktop_entry(
                    a.get("desktop_id", ""),
                    a.get("orig_exec", ""),
                    a.get("categories") or (),
                )
            )
            and a.get("gpu_mode", "default") != "default"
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
            clean_all_btn.connect("clicked", lambda _b: self._clean_waydroid_overrides())
            pack(stale_row, clean_all_btn)
            pack(row_box, stale_row)

        verify_dev_cmd = gpu_routing.WAYDROID_VERIFY_DEVICE_CMD
        verify_gl_cmd = gpu_routing.WAYDROID_VERIFY_RENDERER_CMD
        pack(row_box, wrap_label(
            tr(
                "Waydroid runs in an LXC container using config_nodes / waydroid_base.prop / waydroid.cfg. "
                "Verify active device with `{dev_cmd}` and GLES/Vulkan renderer with `{gl_cmd}` "
                "(Niri still composites windows on its own render-drm-device; Intel i915 gt_act_freq_mhz may read 0 between frames due to RC6 power-saving).",
                "Waydroid 运行在 LXC 容器中，由容器配置统一绑定渲染节点。验证容器设备请运行「{dev_cmd}」，验证 GLES/Vulkan 渲染器请运行「{gl_cmd}」"
                "（Niri 合成器仍使用自身配置的渲染节点合成画面；i915 核显在帧间隔进入 RC6 节能时 gt_act_freq_mhz 瞬时采样可能为 0，属正常现象）。",
            ).format(dev_cmd=verify_dev_cmd, gl_cmd=verify_gl_cmd),
            "hint",
        ))

        igpu = data.get("igpu")
        dgpu = data.get("dgpu")
        active_role = matched["role"] if matched else ""
        igpu_synced = (active_role == "igpu") and not mismatch
        dgpu_synced = (active_role == "dgpu") and not mismatch

        btn_row = Gtk.Box(spacing=8)
        has_btns = False
        if igpu and igpu.get("render_node"):
            lbl = tr("Using iGPU", "当前使用核显") if igpu_synced else tr("Switch to iGPU", "切换至核显")
            igpu_btn = style(Gtk.Button(label=lbl), "small-button" if igpu_synced else "accent-button")
            if not igpu_synced:
                igpu_btn.get_style_context().add_class("small-button")
            igpu_btn.set_sensitive(not igpu_synced)
            igpu_btn.connect("clicked", lambda _b, g=igpu: self._launch_waydroid_gpu_switch(g))
            pack(btn_row, igpu_btn)
            self._waydroid_igpu_btn = igpu_btn
            has_btns = True

        if dgpu and dgpu.get("render_node"):
            lbl = tr("Using dGPU", "当前使用独显") if dgpu_synced else tr("Switch to dGPU", "切换至独显")
            dgpu_btn = style(Gtk.Button(label=lbl), "small-button" if dgpu_synced else "accent-button")
            if not dgpu_synced:
                dgpu_btn.get_style_context().add_class("small-button")
            dgpu_btn.set_sensitive(not dgpu_synced)
            dgpu_btn.connect("clicked", lambda _b, g=dgpu: self._launch_waydroid_gpu_switch(g))
            pack(btn_row, dgpu_btn)
            self._waydroid_dgpu_btn = dgpu_btn
            has_btns = True

        copy_target = None
        copy_lbl = tr("Copy command", "复制命令")
        if igpu_synced and dgpu and dgpu.get("render_node"):
            copy_target = dgpu
            copy_lbl = tr("Copy dGPU command", "复制切独显命令")
        elif dgpu_synced and igpu and igpu.get("render_node"):
            copy_target = igpu
            copy_lbl = tr("Copy iGPU command", "复制切核显命令")
        elif mismatch and matched and matched.get("render_node"):
            copy_target = matched
            copy_lbl = tr("Copy sync command", "复制同步命令")
        elif igpu and igpu.get("render_node"):
            copy_target = igpu
            copy_lbl = tr("Copy iGPU command", "复制切核显命令")
        elif dgpu and dgpu.get("render_node"):
            copy_target = dgpu
            copy_lbl = tr("Copy dGPU command", "复制切独显命令")

        if copy_target is not None:
            copy_cmd = gpu_routing.build_waydroid_gpu_switch_command(copy_target)
            copy_btn = style(Gtk.Button(label=copy_lbl), "small-button")
            copy_btn.connect(
                "clicked",
                lambda _b, c=copy_cmd: self._copy_text(c, tr("Waydroid GPU switch command", "Waydroid 显卡切换命令")),
            )
            pack(btn_row, copy_btn)
            self._waydroid_copy_btn = copy_btn
            has_btns = True

        verify_btn = style(Gtk.Button(label=tr("Copy verify command", "复制验证命令")), "small-button")
        verify_btn.connect(
            "clicked",
            lambda _b: self._copy_text(
                gpu_routing.WAYDROID_VERIFY_COMMAND,
                tr("Waydroid GPU verify command", "Waydroid 显卡验证命令"),
            ),
        )
        pack(btn_row, verify_btn)
        self._waydroid_verify_btn = verify_btn
        has_btns = True

        if has_btns:
            pack(row_box, btn_row)

        pack(self.waydroid_gpu_box, row_box)
        self.waydroid_gpu_box.show_all()

    def _render_gpu_cli_snippets(self, data: dict):
        for ch in self.gpu_cli_box.get_children():
            ch.destroy()
        runner = data.get("gpu_run_path") or "~/.config/niri/scripts/gpu-run"
        # Prefer clean ~/.config/niri/scripts/gpu-run display when under $HOME without shell metachars.
        home_str = str(Path.home())
        display_runner = runner
        if runner.startswith(home_str + "/"):
            candidate = "~" + runner[len(home_str):]
            if not any(ch in candidate for ch in " \t'\"$&;|()"):
                display_runner = candidate
            else:
                display_runner = shlex.quote(runner)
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
            box = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=3), "dep-row")
            head = Gtk.Box(spacing=6)
            pack(head, wrap_label(title_txt, "control-label"), True)
            copy_btn = style(Gtk.Button(label=tr("Copy", "复制")), "small-button")
            copy_btn.connect("clicked", lambda _b, c=cmd_txt: self._copy_text(c, c))
            pack(head, copy_btn)
            pack(box, head)
            cmd_lbl = pack(box, wrap_label(cmd_txt, "dep-pkg-name"))
            cmd_lbl.set_selectable(True)
            pack(self.gpu_cli_box, box)
        self.gpu_cli_box.show_all()

    def _on_subtab(self, key: str):
        self.stack.set_visible_child_name(key)

    def select_subtab(self, key: str | None):
        if key:
            self.subtabs.select(key, notify=True)

    def cycle_subtab(self, delta: int):
        self.subtabs.cycle(delta)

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

    def _on_perf_rule_tab_toggled(self, btn: Gtk.ToggleButton, tab_key: str):
        if self._populating_perf_rules:
            return
        all_tabs = (
            ("rules", self.perf_tab_rules_btn),
            ("running", self.perf_tab_running_btn),
            ("installed", self.perf_tab_installed_btn),
        )
        if not btn.get_active():
            if not any(w.get_active() for _k, w in all_tabs):
                self._populating_perf_rules = True
                try:
                    btn.set_active(True)
                finally:
                    self._populating_perf_rules = False
            return
        self._perf_rules_tab = tab_key
        self._perf_rules_show_all = False
        self._populating_perf_rules = True
        try:
            for key, widget in all_tabs:
                if widget.get_active() != (key == tab_key):
                    widget.set_active(key == tab_key)
        finally:
            self._populating_perf_rules = False
        self._rebuild_perf_rule_rows()

    def refresh_perf_rules(self):
        apps_snapshot = self._gpu_routing_data.get("apps")
        installed = list(apps_snapshot) if apps_snapshot else None
        self.panel.work(lambda: perf_backend.list_selectable_apps(installed_apps=installed), self._render_perf_rules)

    def _render_perf_rules(self, data: dict):
        self._perf_rules_data = data or {"rules": [], "running": [], "installed": [], "active_matches": []}
        rules = self._perf_rules_data.get("rules") or []
        running = self._perf_rules_data.get("running") or []
        self.perf_tab_rules_btn.set_label(tr(f"Selected ({len(rules)})", f"已选规则（{len(rules)}）"))
        self.perf_tab_running_btn.set_label(tr(f"Running ({len(running)})", f"当前运行（{len(running)}）"))
        self.perf_rules_clear_btn.set_sensitive(bool(rules))
        self._rebuild_perf_rule_rows()

    def _rebuild_perf_rule_rows(self):
        self._populating_perf_rules = True
        try:
            for ch in self.perf_rule_rows.get_children():
                ch.destroy()
            for ch in self.perf_rule_footer.get_children():
                ch.destroy()

            query = (self.perf_rule_search.get_text() or "").strip().casefold()
            tab = self._perf_rules_tab
            if tab == "rules":
                items = list(self._perf_rules_data.get("rules") or [])
            elif tab == "running":
                items = list(self._perf_rules_data.get("running") or [])
            else:
                items = list(self._perf_rules_data.get("installed") or [])

            if query:
                filtered = []
                for item in items:
                    hay = " ".join((
                        str(item.get("label") or ""),
                        str(item.get("name_en") or ""),
                        str(item.get("match") or ""),
                        str(item.get("title") or ""),
                        str(item.get("desktop_id") or ""),
                        " ".join(item.get("aliases") or ()),
                    )).casefold()
                    if query in hay:
                        filtered.append(item)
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
                info_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
                info_box._row_expand = True
                pack(info_box, wrap_label(str(item.get("label") or item.get("match") or ""), "control-label"))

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

                row_children: list[Gtk.Widget] = [_app_icon_widget(str(item.get("icon") or "")), info_box]
                if item.get("is_running"):
                    row_children.append(status_badge(tr("Running", "运行中"), "ok"))

                if tab == "rules":
                    combo = Gtk.ComboBoxText()
                    for mid, mlbl in self._perf_target_mode_choices(include_off=False):
                        combo.append(mid, mlbl)
                    combo.set_active_id(item["mode"])
                    combo.set_valign(Gtk.Align.CENTER)
                    combo.connect("changed", self._on_perf_rule_mode_changed, dict(item), False)
                    row_children.append(combo)

                    sw = Gtk.Switch()
                    sw.set_valign(Gtk.Align.CENTER)
                    sw.set_active(bool(item.get("enabled", True)))
                    sw.set_tooltip_text(tr("Enable or pause this rule", "启用或暂停该规则"))
                    sw.connect("state-set", self._on_perf_rule_toggled, item["id"])
                    row_children.append(sw)

                    rm_btn = style(Gtk.Button(label="×"), "flat")
                    rm_btn.set_valign(Gtk.Align.CENTER)
                    rm_btn.set_tooltip_text(tr("Remove rule", "移除规则"))
                    rm_btn.connect("clicked", lambda _b, rid=item["id"], lbl=item["label"]: self._remove_perf_rule(rid, lbl))
                    row_children.append(rm_btn)
                else:
                    active_mode = item.get("configured_mode") or "off"
                    if active_mode != "off":
                        row_children.append(status_badge(perf_backend.mode_meta(active_mode)["short"], "info"))
                    combo = Gtk.ComboBoxText()
                    for mid, mlbl in self._perf_target_mode_choices(include_off=True):
                        combo.append(mid, mlbl)
                    combo.set_active_id(active_mode)
                    combo.set_valign(Gtk.Align.CENTER)
                    combo.connect("changed", self._on_perf_rule_mode_changed, dict(item), True)
                    row_children.append(combo)

                pack(self.perf_rule_rows, data_row(*row_children))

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
        finally:
            self._populating_perf_rules = False

    def _on_perf_rule_mode_changed(self, combo: Gtk.ComboBoxText, item: dict, allow_off: bool):
        if self._populating_perf_rules:
            return
        chosen = combo.get_active_id() or ""
        if not chosen:
            return
        rule_id = str(item.get("rule_id") or item.get("id") or "")
        label = str(item.get("label") or item.get("match") or rule_id)
        if allow_off and chosen == "off":
            self._remove_perf_rule(rule_id, label)
            return
        existing = next(
            (r for r in (self._perf_rules_data.get("rules") or ()) if str(r.get("id") or "") == rule_id),
            None,
        )
        if existing is not None:
            payload = {
                "id": rule_id,
                "label": str(existing.get("label") or label),
                "match": str(existing.get("match") or item.get("match") or ""),
                "title": str(existing.get("title") or item.get("title") or ""),
                "aliases": list(existing.get("aliases") or item.get("aliases") or ()),
                "mode": chosen,
                "enabled": bool(existing.get("enabled", True)),
                "match_process": bool(existing.get("match_process", False)),
                "icon": str(existing.get("icon") or item.get("icon") or ""),
            }
        else:
            payload = {
                "id": rule_id,
                "label": label,
                "match": str(item.get("match") or ""),
                "title": str(item.get("title") or ""),
                "aliases": list(item.get("aliases") or ()),
                "mode": chosen,
                "enabled": bool(item.get("enabled", True)) if not allow_off else True,
                "match_process": bool(item.get("match_process", False)),
                "icon": str(item.get("icon") or ""),
            }
        apps_snapshot = self._gpu_routing_data.get("apps")
        installed = list(apps_snapshot) if apps_snapshot else None
        def op():
            perf_backend.upsert_app_rule(payload)
            tweaks.notify_bar_prefs_changed()
            return perf_backend.read_state(detailed=True), perf_backend.list_selectable_apps(installed_apps=installed)
        def done(res):
            st, selectable = res
            self._render_perf_rules(selectable)
            self._render_hw(st)
            self.panel.feedback(
                tr("Rule saved: {app} → {mode}", "已保存调度规则：{app} → {mode}").format(
                    app=label, mode=perf_backend.mode_meta(chosen)["label"],
                )
            )
        def on_err(err):
            self._rebuild_perf_rule_rows()
            self.panel.feedback(str(err), True)
        self.panel.work(op, done, on_err, commit=True)

    def _on_perf_rule_toggled(self, _switch: Gtk.Switch, state: bool, rule_id: str):
        if self._populating_perf_rules:
            return False
        apps_snapshot = self._gpu_routing_data.get("apps")
        installed = list(apps_snapshot) if apps_snapshot else None
        def op():
            perf_backend.toggle_app_rule(rule_id, bool(state))
            tweaks.notify_bar_prefs_changed()
            return perf_backend.read_state(detailed=True), perf_backend.list_selectable_apps(installed_apps=installed)
        def done(res):
            st, selectable = res
            self._render_perf_rules(selectable)
            self._render_hw(st)
        def on_err(err):
            self._rebuild_perf_rule_rows()
            self.panel.feedback(str(err), True)
        self.panel.work(op, done, on_err, commit=True)
        return False

    def _remove_perf_rule(self, rule_id: str, label: str):
        installed = self._gpu_routing_data.get("apps") or None
        def op():
            perf_backend.remove_app_rule(rule_id)
            tweaks.notify_bar_prefs_changed()
            return perf_backend.read_state(detailed=True), perf_backend.list_selectable_apps(installed_apps=installed)
        def done(res):
            st, selectable = res
            self._render_perf_rules(selectable)
            self._render_hw(st)
            self.panel.feedback(tr("Removed scheduling rule for {app}", "已移除 {app} 的自动调度规则").format(app=label))
        self.panel.work(op, done, lambda err: self.panel.feedback(str(err), True), commit=True)

    def _clear_all_perf_rules(self):
        installed = self._gpu_routing_data.get("apps") or None
        def op():
            perf_backend.set_app_rules([])
            tweaks.notify_bar_prefs_changed()
            return perf_backend.read_state(detailed=True), perf_backend.list_selectable_apps(installed_apps=installed)
        def done(res):
            st, selectable = res
            self._render_perf_rules(selectable)
            self._render_hw(st)
            self.panel.feedback(tr("Cleared all app scheduling rules", "已清空全部应用调度规则"))
        self.panel.work(op, done, lambda err: self.panel.feedback(str(err), True), commit=True)

    def _add_custom_perf_rule(self):
        match_txt = (self.perf_custom_match.get_text() or "").strip()
        title_txt = (self.perf_custom_title.get_text() or "").strip()
        mode_id = self.perf_custom_mode.get_active_id() or "performance"
        match_proc = bool(self.perf_custom_proc.get_active())
        if not match_txt and not title_txt:
            self.panel.feedback(tr("Enter an app_id/process name or window title keyword", "请输入 app_id/进程名或窗口标题关键词"), True)
            return
        payload = {
            "match": match_txt,
            "title": title_txt,
            "mode": mode_id,
            "enabled": True,
            "match_process": match_proc,
        }
        installed = self._gpu_routing_data.get("apps") or None
        def op():
            perf_backend.upsert_app_rule(payload)
            tweaks.notify_bar_prefs_changed()
            return perf_backend.read_state(detailed=True), perf_backend.list_selectable_apps(installed_apps=installed)
        def done(res):
            st, selectable = res
            self.perf_custom_match.set_text("")
            self.perf_custom_title.set_text("")
            self.perf_custom_proc.set_active(False)
            self._perf_rules_tab = "rules"
            self._populating_perf_rules = True
            try:
                self.perf_tab_rules_btn.set_active(True)
                self.perf_tab_running_btn.set_active(False)
                self.perf_tab_installed_btn.set_active(False)
            finally:
                self._populating_perf_rules = False
            self._render_perf_rules(selectable)
            self._render_hw(st)
            self.panel.feedback(
                tr("Added rule: {target} → {mode}", "已添加规则：{target} → {mode}").format(
                    target=title_txt or match_txt, mode=perf_backend.mode_meta(mode_id)["label"],
                )
            )
        self.panel.work(op, done, lambda err: self.panel.feedback(str(err), True), commit=True)

    def refresh(self):
        self.perf_strip.refresh()

        def _collect():
            hw = perf_backend.read_state(detailed=True)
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

        self.panel.work(_collect, self._render_all)

    def _fill_rows(self, container: Gtk.Box, rows: tuple[tuple[str, str, str], ...]):
        for child in container.get_children():
            child.destroy()
        for k, v, kind in rows:
            pack(container, data_row(wrap_label(k, "control-label"), status_badge(v, kind)))
        container.show_all()

    def _render_all(self, bundle: dict):
        self._render_hw(bundle["hw"])
        self._render_perf_rules(bundle.get("perf_rules") or {})
        self._render_gpu_routing(bundle["routing"])
        self._render_arc_guard(bundle["arc"])
        self._render_zram(bundle["zram"], bundle["zram_raw"])
        self._render_earlyoom(bundle["eo"], bundle["eo_raw"])

    def _render_arc_guard(self, arc: dict):
        needs_mk = bool(arc.get("needs_mkinitcpio"))
        if arc["psr_sync"] == "live":
            psr_lbl = (
                tr("Active (kernel cmdline)", "生效（内核启动参数）")
                if arc.get("psr_cmdline") and not arc.get("psr_configured")
                else tr("Active (module load)", "生效（模块加载）")
            )
        elif arc["psr_sync"] == "reboot":
            psr_lbl = (
                tr("Run mkinitcpio & reboot", "需先重建 initramfs 再重启")
                if needs_mk
                else tr("Reboot required", "需重启生效")
            )
        else:
            psr_lbl = tr("Check config", "请检查配置")
        pcie_lbl = f"power={arc['power_control'] or '?'} · d3cold={arc['d3cold_allowed'] or '?'}"
        render_lbl = (arc["render_drm_device"].rsplit("/", 1)[-1] if arc["render_drm_device"] else "—")
        cmd_lbl = " ".join(arc["xe_cmdline"]) if arc["xe_cmdline"] else tr("None (modprobe)", "无（由 modprobe 管理）")
        slot_suffix = f" ({arc['pci_slot']})" if arc.get("pci_slot") else ""
        rows: list[tuple[str, str, str]] = [
            (tr("Xe PSR disable (enable_psr=0)", "xe/PSR 禁用参数（enable_psr=0）"), psr_lbl,
             "ok" if arc["psr_sync"] == "live" else "warn"),
            (tr(f"PCIe runtime PM{slot_suffix}", f"PCIe 电源管理状态{slot_suffix}"), pcie_lbl,
             "ok" if arc["pcie_sync"] == "live" else "warn"),
            (tr("Kernel cmdline xe.*", "内核命令行 xe 参数"), cmd_lbl, "info"),
            (tr("Niri render-drm-device", "Niri 渲染节点配置"), render_lbl,
             "ok" if arc["render_sync"] == "live" else "warn"),
        ]
        if needs_mk:
            rows.append((
                tr("Early KMS initramfs (kms/modconf)", "早期 KMS 镜像（kms/modconf）"),
                tr("Run {cmd} before reboot", "修改后请先运行 {cmd} 再重启").format(cmd="sudo mkinitcpio -P"),
                "warn" if arc["psr_sync"] == "reboot" else "info",
            ))
        self._fill_rows(self.xe_rows, tuple(rows))
        strips = getattr(self.xe_card, "provenance_strips", ())
        if len(strips) >= 3:
            strips[0].update_manual(arc["psr_sync"], arc["modprobe_path"],
                                    values_text="enable_psr=0" if (arc["psr_configured"] or arc.get("psr_cmdline")) else "—",
                                    detail=arc["psr_detail"])
            strips[1].update_manual(arc["pcie_sync"], arc["udev_path"],
                                    values_text=pcie_lbl)
            strips[2].update_manual(arc["render_sync"], "conf/local.kdl", line=arc["render_line"],
                                    values_text=render_lbl)

    def _render_zram(self, zram: dict, raw_text: str):
        self._zram_orig_text = raw_text
        disk = zram["disk"]
        self._zram_extra = dict(disk.get("extra") or {})

        live_gib = zram["live_disksize_mib"] / 1024.0
        data_mib = zram["data_bytes"] / (1024 * 1024)
        compr_mib = zram["compr_bytes"] / (1024 * 1024)
        avail_gib = zram["mem_available_bytes"] / (1024 ** 3)
        self._fill_rows(self.zram_live_rows, (
            (tr("Live ZRAM block", "实时 ZRAM 容量与算法"),
             f"{live_gib:.1f} GiB · {zram['live_algo'] or '—'}",
             "ok" if zram["sync"] == "live" else "warn"),
            (tr("Compression usage", "压缩占用 / 原始数据"),
             f"{compr_mib:.0f} MiB / {data_mib:.0f} MiB", "info"),
            (tr("MemAvailable headroom", "可用内存余量"),
             f"{avail_gib:.1f} GiB", "ok" if zram["can_apply_now"] else "warn"),
        ))

        self.zram_size_entry.set_text(str(disk.get("zram_size", "16384")))
        self.zram_algo_combo.remove_all()
        algos = list(zram.get("available_algos") or ["zstd", "lz4", "lzo-rle"])
        disk_algo = str(disk.get("compression_algorithm") or "zstd").strip() or "zstd"
        if disk_algo not in algos:
            algos.append(disk_algo)
        for a in algos:
            self.zram_algo_combo.append(a, a)
        self.zram_algo_combo.set_active_id(disk_algo)
        disk_fs = str(disk.get("fs_type") or "swap").strip() or "swap"
        if not self.zram_fs_combo.set_active_id(disk_fs):
            self.zram_fs_combo.append(disk_fs, disk_fs)
            self.zram_fs_combo.set_active_id(disk_fs)
        self.zram_prio_spin.set_value(int(disk.get("swap_priority", 100)))
        self.zram_apply_now_btn.set_sensitive(bool(zram["can_apply_now"]))

        strip = getattr(self.zram_card, "provenance_strip", None)
        if strip is not None:
            disk_mib = zram.get("disk_mib")
            disk_txt = f"{disk_mib / 1024.0:.1f} GiB" if disk_mib else disk.get("zram_size", "—")
            strip.update_manual(
                zram["sync"], "/etc/systemd/zram-generator.conf", line=2,
                values_text=tr(f"Live {live_gib:.1f} GiB · Disk {disk_txt}", f"实时 {live_gib:.1f} GiB · 磁盘 {disk_txt}"),
            )

    def _render_earlyoom(self, eo: dict, raw_text: str):
        self._earlyoom_orig_text = raw_text
        disk = eo["disk"]
        self._earlyoom_avoid = list(disk.get("avoid") or [])
        self._earlyoom_prefer = list(disk.get("prefer") or [])
        self._earlyoom_extra_args = list(disk.get("extra_args") or [])
        self._earlyoom_avoid_anchored = bool(disk.get("avoid_anchored", True))
        self._earlyoom_prefer_anchored = bool(disk.get("prefer_anchored", True))

        self.eo_mem_warn.set_text(str(disk.get("mem_warn", "")))
        self.eo_mem_kill.set_text(str(disk.get("mem_kill", "")))
        self.eo_swap_warn.set_text(str(disk.get("swap_warn", "")))
        self.eo_swap_kill.set_text(str(disk.get("swap_kill", "")))
        self.eo_interval_spin.set_value(int(disk.get("report_interval", 3600)))
        self._rebuild_earlyoom_chips()

        sync = eo["sync"]
        state_lbl = tr("Synced with /proc cmdline", "与运行参数完全一致") if sync == "live" else (
            tr("Drift (restart to apply)", "配置已变（需重启生效）") if sync == "drift" else tr("Not running", "未运行")
        )
        self._fill_rows(self.earlyoom_status_rows, (
            (tr("Running daemon cmdline", "守护进程实参校验"), state_lbl, "ok" if sync == "live" else "warn"),
        ))
        strip = getattr(self.earlyoom_card, "provenance_strip", None)
        if strip is not None:
            strip.update_manual(sync, "/etc/default/earlyoom", values_text=state_lbl, detail=eo.get("detail", ""))

    def _render_hw(self, st: dict):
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
        self._fill_rows(self.hw_rows, (
            (tr("Active mode", "当前性能模式"), f"{st['glyph']} {st['label']}", "ok"),
            (tr("Auto switching", "自动模式切换"), auto_lbl, "ok" if st.get("auto_dynamic") else "info"),
            (tr("Baseline mode", "默认基础档位"), perf_backend.mode_meta(st.get("work_mode", "balanced"))["label"], "info"),
            (tr("Last switch reason", "最近切换原因"), st.get("reason") or tr("Manual / Startup", "初始基线"), "info"),
            (tr("Active subsystems", "联动子系统"), subs, "info"),
            (tr("GameMode daemon", "GameMode 守护"),
             tr("Active", "运行中") if st["gamemode_active"] else (tr("Standby", "待命") if st["gamemode_installed"] else tr("Not installed", "未安装")),
             "ok" if st["gamemode_active"] else ("info" if st["gamemode_installed"] else "warn")),
        ))

        freq_txt = f"{st['cpu_freq_mhz']} MHz (avg {st['cpu_avg_freq_mhz']} MHz)" if st.get("cpu_freq_mhz") else "—"
        temp_txt = f"{st['cpu_temp_c']:.1f}°C" if st.get("cpu_temp_c") is not None else "—"
        self._fill_rows(self.cpu_rows, (
            (tr("Processor", "处理器型号"), st.get("cpu_model") or "—", "info"),
            (tr("Logical threads", "逻辑线程"), str(st.get("cpu_threads") or "—"), "info"),
            (tr("Live clock", "实时频率"), freq_txt, "ok"),
            (tr("Package temperature", "封装温度"), temp_txt, "ok" if (st.get("cpu_temp_c") or 0) < 75 else "warn"),
            (tr("Scaling governor", "CPU 调频器"), st.get("governor", "—"), "info"),
            (tr("Energy preference (EPP)", "能效偏好（EPP）"), st.get("epp", "—"), "info"),
        ))

        scx_st = st.get("scx_state", "unsupported")
        scx_ops = st.get("scx_scheduler") or st.get("scx_ops") or tr("Kernel EEVDF", "内核默认 EEVDF")
        self._fill_rows(self.scx_rows, (
            (tr("Kernel sched_ext support", "内核 sched_ext 支持"),
             tr("Built-in", "内核已支持") if st.get("scx_available") else tr("Unsupported", "不支持"),
             "ok" if st.get("scx_available") else "warn"),
            (tr("Current BPF scheduler", "当前活动调度器"), f"{scx_st} · {scx_ops}", "ok" if scx_st == "enabled" else "info"),
        ))

        g_clk = (f"{st['gpu_freq_mhz']} / {st['gpu_max_freq_mhz']} MHz"
                 if st.get("gpu_freq_mhz") is not None and st.get("gpu_max_freq_mhz") else "—")
        g_temp = (f"Pkg {st['gpu_temp_c']:.0f}°C" + (f" · VRAM {st['gpu_vram_temp_c']:.0f}°C" if st.get("gpu_vram_temp_c") is not None else "")
                  if st.get("gpu_temp_c") is not None else "—")
        g_fan = (tr("0 RPM (Idle)", "0 RPM（停转）") if st.get("gpu_fan_rpm") == 0
                 else (f"{st['gpu_fan_rpm']} RPM" if st.get("gpu_fan_rpm") is not None else "—"))
        self._fill_rows(self.gpu_rows, (
            (tr("DRM device & driver", "显卡设备与驱动"), f"{st.get('gpu_card') or '—'} ({st.get('gpu_driver') or '—'})", "ok"),
            (tr("GT frequency", "核心实时频率"), g_clk, "info"),
            (tr("GPU temperature", "核心与显存温度"), g_temp, "ok"),
            (tr("Power limit (PL)", "功耗上限"), f"{st['gpu_power_cap_w']:.0f} W" if st.get("gpu_power_cap_w") else "—", "info"),
            (tr("Cooling fans", "显卡风扇转速"), g_fan, "info"),
        ))

        if st.get("zram_active"):
            zram_algo = _read_live_zram_algorithm(st)
            zram_lbl = (
                tr("Active ({algo})", "运行中（{algo}）").format(algo=zram_algo)
                if zram_algo
                else tr("Active", "运行中")
            )
        else:
            zram_lbl = tr("Inactive", "未启用")
        self._fill_rows(self.mem_rows, (
            (tr("ZRAM compressed swap", "ZRAM 压缩内存"),
             zram_lbl,
             "ok" if st.get("zram_active") else "warn"),
            (tr("Live vm.swappiness", "当前 vm.swappiness"), str(st.get("swappiness") if st.get("swappiness") is not None else "—"), "info"),
            (tr("EarlyOOM service", "EarlyOOM 服务"),
             tr("Active", "运行中") if st.get("earlyoom_active") else tr("Stopped", "未运行"),
             "ok" if st.get("earlyoom_active") else "warn"),
            (tr("NVMe I/O scheduler", "NVMe 磁盘 I/O 调度"), st.get("nvme_scheduler", "none"), "ok"),
        ))
