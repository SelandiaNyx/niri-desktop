"""Monitor & Processes page: live sparklines, interactive process manager and hardware summary."""
from __future__ import annotations

import subprocess

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk

from _panel_runtime import (
    AsyncGate,
    clear_container,
    copy_to_clipboard,
    snapshot_changed,
    widget_alive,
)
from control_widgets import (
    card_grid,
    data_row,
    grid_add,
    inline_confirm_bar,
    pack,
    status_badge,
    style,
    wrap_label,
)
from i18n import tr
from omni_ui import bento_card, run_terminal_command
from page_host import PageEntry
from panel_support import box, button, label, scroller
import process_backend
from sparkline_widget import Sparkline


class SystemPage:
    def _build_system(self):
        from metrics import MetricsSampler
        self.metrics_sampler = MetricsSampler(detailed=True)
        self.process_sampler = process_backend.ProcessSampler()
        self.metrics_busy = False
        self.system_info_busy = False
        self._proc_sort = "cpu"
        self._proc_search_timer = None
        self._metrics_followup_source = None
        self._ports_gate = AsyncGate()

        body = box(spacing=12)
        system_scroller = scroller(body)
        system_scroller.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.ALWAYS)

        header = pack(body, box(False, 6))
        pack(header, label(tr("LIVE TELEMETRY", "实时硬件监控"), "section-title"), True)
        pack(header, label(tr("2 s interval", "每 2 秒刷新"), "hint"))

        pack(body, self._build_metric_cards())
        pack(body, self._build_gpu_live_section())
        pack(body, self._build_process_card())
        pack(body, self._build_lower_system_grid())
        self._refresh_open_ports()
        return PageEntry(body, system_scroller)

    def _build_metric_cards(self) -> Gtk.Grid:
        grid = Gtk.Grid(column_spacing=10, row_spacing=10, column_homogeneous=True)
        self.metric_values = {}
        self.metric_details = {}
        self.metric_bars = {}
        self.metric_sparks = {}
        spark_colors = {
            "cpu": (0.62, 0.66, 1.0),
            "memory": (1.0, 0.55, 0.78),
            "gpu": (0.49, 0.88, 0.75),
            "disk": (1.0, 0.85, 0.47),
        }
        columns = 4 if self.panel_width >= 1220 else 2
        for index, (key, title) in enumerate([
            ("cpu", tr("CPU", "处理器")), ("memory", tr("RAM", "内存")),
            ("gpu", tr("GPU", "显卡")), ("disk", tr("Storage (/)", "根目录存储")),
        ]):
            metric = box(spacing=5, css="metric-card")
            pack(metric, label(title, "hint"))
            self.metric_values[key] = pack(metric, label("—", "metric-value"))
            spark = Sparkline(spark_colors[key], max_points=45, height=28)
            self.metric_sparks[key] = pack(metric, spark)
            progress = Gtk.ProgressBar()
            progress.get_style_context().add_class("metric-progress")
            self.metric_bars[key] = pack(metric, progress)
            self.metric_details[key] = pack(metric, wrap_label(tr("Reading…", "读取中…"), "hint"))
            grid.attach(metric, index % columns, index // columns, 1, 1)
        return grid

    def _build_gpu_live_section(self) -> Gtk.Box:
        self._gpu_cards = {}
        self._gpu_card_order = ()
        section = box(spacing=8)
        self.gpu_live_section = section
        gpu_hdr = pack(section, Gtk.Box(spacing=8))
        self.gpu_live_heading = pack(
            gpu_hdr,
            label(tr("DUAL-GPU LIVE TELEMETRY", "双显卡实时监控"), "section-title"),
            True,
        )
        gpu_pref_btn = style(Gtk.Button(label=tr("Per-App GPU", "应用显卡分配")), "small-button")
        gpu_pref_btn.connect("clicked", lambda _: self.select_control_tab("performance", subtab="gpu"))
        pack(gpu_hdr, gpu_pref_btn)
        gpu_nvtop_btn = style(Gtk.Button(label=tr("sudo nvtop", "提权 nvtop")), "small-button")
        gpu_nvtop_btn.connect(
            "clicked",
            lambda _: self.launch_external(
                run_terminal_command(
                    ["sudo", "nvtop"],
                    title=tr("GPU Monitor (sudo nvtop)", "双显卡进程监控（nvtop）"),
                )
            ),
        )
        pack(gpu_hdr, gpu_nvtop_btn)
        self.gpu_live_grid = Gtk.Grid(column_spacing=10, row_spacing=10, column_homogeneous=True)
        pack(section, self.gpu_live_grid)
        return section

    def _build_process_card(self) -> Gtk.Box:
        proc_card = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8), "card")
        phdr = pack(proc_card, Gtk.Box(spacing=8))
        pack(phdr, label(tr("PROCESS MANAGER", "实时进程管理"), "section-title"), True)
        self.proc_search = Gtk.SearchEntry()
        self.proc_search.set_placeholder_text(tr("Search process or PID…", "搜索进程名或 PID…"))
        self.proc_search.connect("search-changed", self._on_proc_search)
        pack(phdr, self.proc_search)
        self.proc_sort_combo = Gtk.ComboBoxText()
        self.proc_sort_combo.append("cpu", tr("Sort: CPU", "按 CPU 排序"))
        self.proc_sort_combo.append("memory", tr("Sort: RAM", "按内存排序"))
        self.proc_sort_combo.append("name", tr("Sort: Name", "按名称排序"))
        self.proc_sort_combo.set_active_id("cpu")
        self.proc_sort_combo.connect("changed", self._on_proc_sort)
        pack(phdr, self.proc_sort_combo)

        self.proc_confirm_slot = pack(proc_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        self.proc_confirm_slot.set_no_show_all(True)
        self.proc_list = pack(proc_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=5))
        return proc_card

    def _build_lower_system_grid(self) -> Gtk.Widget:
        wide = self.panel_width >= 1040
        lower = card_grid(wide, 12)

        left_col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        network = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8), "card")
        pack(network, label(tr("NETWORK THROUGHPUT", "实时网络速率"), "section-title"))
        rates = pack(network, box(False, 10))
        for key, heading in [("download", tr("↓ Download", "↓ 下载")), ("upload", tr("↑ Upload", "↑ 上传"))]:
            side = pack(rates, box(spacing=4), True)
            pack(side, label(heading, "hint"))
            self.metric_values[key] = pack(side, label("—", "network-rate"))
        self.network_detail = pack(network, wrap_label("", "hint"))
        pack(left_col, network)

        sensors_card = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8), "card")
        pack(sensors_card, label(tr("THERMALS & UPTIME", "温度传感器与运行时间"), "section-title"))
        self.sensor_detail = pack(sensors_card, wrap_label("", "hint"))
        sensors_exp = Gtk.Expander(label=tr("All temperature sensors", "展开全部温度传感器"))
        self.sensor_readings = wrap_label("", "spec-value")
        sensors_exp.add(self.sensor_readings)
        pack(sensors_card, sensors_exp)
        pack(left_col, sensors_card)

        ports_ref = style(Gtk.Button(label=tr("Scan ports", "扫描端口")), "small-button")
        ports_ref.connect("clicked", lambda _: self._refresh_open_ports())
        ports_card = bento_card(tr("LISTENING PORTS & SOCKETS (SS)", "本机监听端口与网络套接字"),
                                icon_name="network-transmit-receive-symbolic", live=True, header_extra=ports_ref)
        self.ports_box = pack(ports_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4))
        pack(left_col, ports_card)
        grid_add(lower, left_col)

        system = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8), "card")
        shdr = pack(system, Gtk.Box(spacing=8))
        pack(shdr, label(tr("ABOUT THIS SYSTEM", "系统与硬件规格"), "section-title"), True)
        self.system_copy = pack(shdr, button(tr("Copy", "复制"), self.copy_system_info, "small-button"))
        self.system_refresh_button = pack(shdr, button(tr("Refresh", "刷新"), self.refresh_system_info, "small-button"))
        self.system_specs = Gtk.Grid(column_spacing=14, row_spacing=6)
        pack(system, self.system_specs)
        self.system_specs_placeholder = label(tr("Reading system…", "正在读取硬件规格…"), "hint")
        self.system_specs.attach(self.system_specs_placeholder, 0, 0, 2, 1)
        self.system_detail = label("", "system-summary", localize=False)
        self.system_detail.set_no_show_all(True)
        self.system_detail.set_visible(False)
        self.display_detail = wrap_label("", "hint")
        self.display_detail.set_no_show_all(True)
        self.inventory_labels = []
        grid_add(lower, system)
        return lower

    def _refresh_open_ports(self):
        gate = getattr(self, "_ports_gate", None)
        if gate is None:
            gate = AsyncGate()
            self._ports_gate = gate
        token = gate.next()

        def scan():
            try:
                res = subprocess.run(["ss", "-tulnH"], capture_output=True, text=True, timeout=3)
                if res.returncode != 0:
                    return []
                rows = []
                for ln in res.stdout.splitlines()[:14]:
                    cols = ln.split()
                    if len(cols) >= 5:
                        rows.append((cols[0], cols[4]))
                return rows
            except (OSError, subprocess.SubprocessError):
                return []

        def done(rows):
            if not gate.is_current(token):
                return
            box_w = getattr(self, "ports_box", None)
            if not widget_alive(box_w, self):
                return
            snap = tuple((str(proto), str(addr)) for proto, addr in (rows or []))
            if not snapshot_changed(box_w, snap):
                return
            clear_container(box_w)
            if not snap:
                pack(box_w, wrap_label(tr("No listening TCP/UDP sockets found.", "未检测到监听端口。"), "hint"))
            for proto, addr in snap:
                pack(box_w, data_row(wrap_label(addr, "control-label"), status_badge(proto.upper(), "info")))
            box_w.show_all()

        self.work(scan, done)

    def _on_proc_search(self, *_):
        if self._proc_search_timer is not None:
            self.pending.discard(self._proc_search_timer)
            GLib.source_remove(self._proc_search_timer)
        self._proc_search_timer = GLib.timeout_add(160, self._debounced_proc)
        self.pending.add(self._proc_search_timer)

    def _debounced_proc(self):
        src = self._proc_search_timer
        self._proc_search_timer = None
        if src is not None:
            self.pending.discard(src)
        if not self.alive:
            return GLib.SOURCE_REMOVE
        self.refresh_metrics()
        return GLib.SOURCE_REMOVE

    def _on_proc_sort(self, combo):
        self._proc_sort = combo.get_active_id() or "cpu"
        self.refresh_metrics()

    def _clear_proc_confirm(self):
        for child in self.proc_confirm_slot.get_children():
            child.destroy()
        self.proc_confirm_slot.hide()

    def _terminate_proc(self, proc: dict, *, force: bool = False):
        if force:
            self._clear_proc_confirm()
            bar, cancel = inline_confirm_bar(
                tr(f"Force kill (SIGKILL) {proc['name']} (PID {proc['pid']})? Unsaved data may be lost.",
                   f"确认强制结束进程 {proc['name']}（PID {proc['pid']}）？未保存数据可能丢失。"),
                tr("Force kill", "确认强杀"),
                lambda: self._do_signal(proc["pid"], True, starttime=proc.get("starttime")),
                self._clear_proc_confirm,
            )
            self.proc_confirm_slot.add(bar)
            self.proc_confirm_slot.set_no_show_all(False)
            self.proc_confirm_slot.show_all()
            self.proc_confirm_slot.set_no_show_all(True)
            cancel.grab_focus()
        else:
            self._do_signal(proc["pid"], False, starttime=proc.get("starttime"))

    def _do_signal(self, pid: int, force: bool, *, starttime: int | None = None):
        self._clear_proc_confirm()
        self.work(
            lambda: process_backend.signal_process(pid, force=force, starttime=starttime),
            lambda _: (self.feedback(tr(f"Sent signal to PID {pid}", f"已向进程 {pid} 发送终止信号")), self.refresh_metrics()),
            lambda err: self.feedback(str(err), True),
            commit=True,
        )

    def start_metrics_tick(self):
        if self.metrics_tick_source is None and self.alive:
            self.metrics_tick_source = GLib.timeout_add_seconds(2, self.refresh_metrics)
            self.pending.add(self.metrics_tick_source)

    def stop_metrics_tick(self):
        source = self.metrics_tick_source
        self.metrics_tick_source = None
        if source is not None:
            self.pending.discard(source)
            GLib.source_remove(source)
        p_src = getattr(self, "_proc_search_timer", None)
        self._proc_search_timer = None
        if p_src is not None:
            self.pending.discard(p_src)
            GLib.source_remove(p_src)
        f_src = getattr(self, "_metrics_followup_source", None)
        self._metrics_followup_source = None
        if f_src is not None:
            self.pending.discard(f_src)
            GLib.source_remove(f_src)
        ports_gate = getattr(self, "_ports_gate", None)
        if ports_gate is not None:
            ports_gate.invalidate()

    def refresh_metrics(self, *, prime=False):
        if not self.alive or getattr(self, "metrics_sampler", None) is None:
            return GLib.SOURCE_REMOVE
        visible_monitor = lambda: self.page_visible("monitor") or self.page_visible("system")
        if not visible_monitor():
            return GLib.SOURCE_CONTINUE
        if not self.metrics_busy:
            self.metrics_busy = True
            generation = getattr(self, "metrics_generation", 0)
            valid = lambda: self.alive and generation == getattr(self, "metrics_generation", 0)
            proc_sampler = getattr(self, "process_sampler", None)
            query = self.proc_search.get_text().strip() if getattr(self, "proc_search", None) else ""
            sort_by = getattr(self, "_proc_sort", "cpu")

            def task():
                if not valid():
                    return None
                if prime:
                    self.metrics_sampler.prime()
                    if proc_sampler is not None:
                        proc_sampler.sample(limit=5)
                if not valid():
                    return None
                self.metrics_sampler.gpu_read_allowed = valid
                vals = self.metrics_sampler.sample()
                procs = proc_sampler.sample(query=query, sort_by=sort_by, limit=18) if proc_sampler is not None else None
                return vals, procs

            def complete(payload=None, error=None):
                self.metrics_busy = False
                if not valid() or (payload is None and error is None):
                    if visible_monitor():
                        self.refresh_metrics(prime=True)
                    return
                if error is not None:
                    self.metrics_error(error)
                else:
                    vals, procs = payload
                    self.apply_metrics(vals)
                    if procs is not None:
                        self._render_processes(procs)
                    if prime and valid():
                        prev_f = getattr(self, "_metrics_followup_source", None)
                        if prev_f is not None:
                            self._metrics_followup_source = None
                            self.pending.discard(prev_f)
                            GLib.source_remove(prev_f)
                        followup_box: list[int] = []

                        def _followup():
                            if followup_box:
                                sid = followup_box[0]
                                self.pending.discard(sid)
                                if getattr(self, "_metrics_followup_source", None) == sid:
                                    self._metrics_followup_source = None
                            if valid() and visible_monitor():
                                self.refresh_metrics(prime=False)
                            return GLib.SOURCE_REMOVE

                        src_id = GLib.timeout_add(120, _followup)
                        followup_box.append(src_id)
                        self._metrics_followup_source = src_id
                        self.pending.add(src_id)
            self.work(task, complete, lambda error: complete(error=error))
        return GLib.SOURCE_CONTINUE

    def _render_processes(self, procs: list[dict]):
        from metrics import format_bytes
        proc_list = getattr(self, "proc_list", None)
        if not proc_list:
            return
        safe_procs = [p for p in (procs or []) if isinstance(p, dict)]
        snap = tuple(
            (
                p.get("pid"),
                str(p.get("name") or ""),
                str(p.get("user") or ""),
                str(p.get("cmdline") or "")[:80],
                round(float(p.get("cpu") or 0.0), 1),
                int(p.get("rss") or 0),
                bool(p.get("protected")),
                p.get("starttime"),
            )
            for p in safe_procs
        )
        if not snapshot_changed(proc_list, snap):
            return
        clear_container(proc_list)
        if not safe_procs:
            pack(proc_list, wrap_label(tr("No matching processes.", "没有匹配的进程。"), "hint"))
        for p, (pid, name, user, cmd, cpu, rss, protected, _st) in zip(safe_procs, snap):
            col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=1)
            col._row_expand = True
            pack(col, wrap_label(f"{name}  (PID {pid})", "control-label"))
            pack(col, wrap_label(f"{user} · {cmd}", "hint"))
            cpu_b = status_badge(f"CPU {cpu:.1f}%", "warn" if cpu >= 40 else "info")
            ram_b = status_badge(format_bytes(rss), "info")
            acts = Gtk.Box(spacing=4)
            pack(acts, cpu_b)
            pack(acts, ram_b)
            if not protected:
                term = style(Gtk.Button(label=tr("End", "结束")), "small-button")
                term.set_tooltip_text(tr("Send SIGTERM (graceful)", "温和终止进程（SIGTERM）"))
                term.connect("clicked", lambda _b, item=p: self._terminate_proc(item, force=False))
                kill = style(Gtk.Button(label="×"), "flat")
                kill.set_tooltip_text(tr("Force kill (SIGKILL)", "强制杀死进程（SIGKILL）"))
                kill.connect("clicked", lambda _b, item=p: self._terminate_proc(item, force=True))
                pack(acts, term)
                pack(acts, kill)
            pack(proc_list, data_row(col, acts))
        proc_list.show_all()

    def metrics_error(self, error):
        self.metrics_busy = False
        self.sensor_detail.set_text(tr("Monitoring unavailable", "监控不可用") + f"\n{error}")

    def apply_metrics(self, values):
        from metrics import format_bytes, format_percent, format_rate, format_uptime, gpu_activity_text
        self.metrics_busy = False
        unavailable = tr("Unavailable", "不可用")

        def metric(key, percent, detail):
            self.metric_values[key].set_text(format_percent(percent))
            self.metric_bars[key].set_fraction(max(0, min(1, percent / 100)) if percent is not None else 0)
            self.metric_bars[key].set_sensitive(percent is not None)
            self.metric_details[key].set_text(detail)
            spark = self.metric_sparks.get(key)
            if spark is not None:
                spark.push(percent)

        load = values.get("load_average")
        cpu_info = values.get("cpu") or {}
        cpu_parts = []
        if cpu_info.get("frequency_mhz") is not None:
            freq_mhz = cpu_info["frequency_mhz"]
            cpu_parts.append(f"{freq_mhz / 1000:.2f} GHz" if freq_mhz >= 1000 else f"{freq_mhz:.0f} MHz")
        if load:
            cpu_parts.append(tr("Load ", "负载 ") + " / ".join(f"{value:.2f}" for value in load))
        metric("cpu", values.get("cpu_percent"), " · ".join(cpu_parts) or unavailable)
        memory = values.get("memory") or {}
        mem_used, mem_total = memory.get("used"), memory.get("total")
        metric("memory", memory.get("percent"),
               f"{format_bytes(mem_used)} / {format_bytes(mem_total)}"
               if (mem_used is not None and mem_total is not None) else unavailable)
        disk = values.get("disk") or {}
        disk_free = disk.get("free")
        metric("disk", disk.get("percent"),
               tr(f"{format_bytes(disk_free)} free", f"可用 {format_bytes(disk_free)}")
               if disk_free is not None else unavailable)
        gpus = values.get("gpus") or []
        measured = [item for item in gpus if item.get("percent") is not None]
        gpu = max(measured, key=lambda item: item["percent"]) if measured else (gpus[0] if gpus else {})
        gpu_lines = []
        for item in gpus:
            parts = [item.get("name") or "GPU", gpu_activity_text(item)]
            if item.get("temperature") is not None:
                parts.append(f"{item['temperature']:.0f}°C")
            if item.get("power_w") is not None:
                parts.append(f"{item['power_w']:.1f} W")
            if item.get("memory_used") is not None and item.get("memory_total") is not None:
                parts.append(f"VRAM {format_bytes(item['memory_used'])} / {format_bytes(item['memory_total'])}")
            gpu_lines.append(" · ".join(parts))
        metric("gpu", gpu.get("percent"), "\n".join(gpu_lines) or unavailable)
        self._render_gpu_live_cards(gpus)

        network = values.get("network") or {}
        self.metric_values["download"].set_text(format_rate(network.get("down_bps")))
        self.metric_values["upload"].set_text(format_rate(network.get("up_bps")))
        self.network_detail.set_text(network.get("interface") or tr("No active interface", "无活动网络接口"))

        sensors = [tr("Uptime ", "已运行 ") + format_uptime(values.get("uptime_seconds"))]
        swap = values.get("swap") or {}
        if swap.get("used") is not None and swap.get("total") is not None:
            sensors.append(tr("Swap ", "交换分区 ") + f"{format_bytes(swap['used'])} / {format_bytes(swap['total'])}")
        temperatures = [t for t in (values.get("temperatures") or []) if isinstance(t, dict)]
        if temperatures:
            measured_t = [item["celsius"] for item in temperatures if item.get("celsius") is not None]
            if measured_t:
                sensors.append(tr(f"Peak {max(measured_t):.0f}°C · {len(temperatures)} sensors",
                                  f"最高温度 {max(measured_t):.0f}°C · {len(temperatures)} 个传感器"))
            self.sensor_readings.set_text("\n".join(
                str(item.get("name") or "sensor") + " · " + (f"{item['celsius']:.0f}°C" if item.get("celsius") is not None else unavailable)
                for item in temperatures
            ))
        else:
            self.sensor_readings.set_text(tr("No temperature sensors", "无温度传感器"))
        self.sensor_detail.set_text(" · ".join(sensors))

    def _render_gpu_live_cards(self, gpus: list[dict]):
        from metrics import format_bytes, format_percent, gpu_activity_text

        section = getattr(self, "gpu_live_section", None)
        grid = getattr(self, "gpu_live_grid", None)
        if section is None or grid is None:
            return
        if not gpus:
            section.set_visible(False)
            return

        section.set_visible(True)
        heading = getattr(self, "gpu_live_heading", None)
        if heading is not None:
            heading.set_text(
                tr("DUAL-GPU LIVE TELEMETRY", "双显卡实时监控")
                if len(gpus) >= 2
                else tr("GPU LIVE TELEMETRY", "显卡实时监控")
            )

        ordered = sorted(
            gpus,
            key=lambda g: (0 if g.get("role") == "dgpu" else 1, g.get("card") or "", g.get("pci_address") or ""),
        )
        keys = tuple(
            g.get("pci_address") or g.get("card") or f"gpu-{idx}"
            for idx, g in enumerate(ordered)
        )
        if keys != self._gpu_card_order:
            for ch in grid.get_children():
                grid.remove(ch)
                ch.destroy()
            self._gpu_cards = {}
            self._gpu_card_order = keys
            cols = 2 if (len(ordered) >= 2 and getattr(self, "panel_width", 1200) >= 820) else 1
            for idx, (key, item) in enumerate(zip(keys, ordered)):
                role = item.get("role") or "dgpu"
                color = (0.35, 0.88, 0.78) if role == "dgpu" else (0.45, 0.72, 1.0)
                card_box = box(spacing=6, css="metric-card")

                top = pack(card_box, Gtk.Box(spacing=6))
                role_badge = status_badge(
                    tr("dGPU", "独显") if role == "dgpu" else tr("iGPU", "核显"),
                    "ok" if role == "dgpu" else "info",
                )
                pack(top, role_badge)
                name_lbl = pack(top, wrap_label(item.get("name") or "GPU", "control-label"), True)
                drv_bits = [b for b in (item.get("driver"), item.get("card")) if b]
                drv_badge = status_badge(" · ".join(drv_bits) or "drm", "info")
                pack(top, drv_badge)

                val_lbl = pack(card_box, label("—", "metric-value"))
                spark = pack(card_box, Sparkline(color, max_points=45, height=34))
                bar = Gtk.ProgressBar()
                bar.get_style_context().add_class("metric-progress")
                pack(card_box, bar)
                stats_lbl = pack(card_box, wrap_label(tr("Waiting for hardware metrics…", "正在采集显卡实时数据…"), "spec-value"))
                detail_lbl = pack(card_box, wrap_label("", "hint"))

                grid.attach(card_box, idx % cols, idx // cols, 1, 1)
                self._gpu_cards[key] = {
                    "card": card_box,
                    "name": name_lbl,
                    "value": val_lbl,
                    "spark": spark,
                    "bar": bar,
                    "stats": stats_lbl,
                    "detail": detail_lbl,
                }
            grid.show_all()

        for key, item in zip(keys, ordered):
            widgets = self._gpu_cards.get(key)
            if not widgets:
                continue
            pct = item.get("percent")
            widgets["name"].set_text(item.get("name") or "GPU")
            widgets["value"].set_text(format_percent(pct))
            widgets["bar"].set_fraction(max(0.0, min(1.0, pct / 100.0)) if pct is not None else 0.0)
            widgets["bar"].set_sensitive(pct is not None)
            widgets["spark"].push(pct)

            stats = []
            if item.get("freq_mhz") is not None:
                if item.get("max_freq_mhz") is not None:
                    stats.append(f"{item['freq_mhz']} / {item['max_freq_mhz']} MHz")
                else:
                    stats.append(f"{item['freq_mhz']} MHz")
            if item.get("temperature") is not None:
                stats.append(f"{item['temperature']:.0f}°C")
            if item.get("power_w") is not None:
                stats.append(f"{item['power_w']:.1f} W")
            if item.get("fan_rpm") is not None:
                stats.append(f"{item['fan_rpm']} RPM")
            if item.get("memory_used") is not None and item.get("memory_total") is not None:
                stats.append(f"VRAM {format_bytes(item['memory_used'])} / {format_bytes(item['memory_total'])}")
            widgets["stats"].set_text(" · ".join(stats) or tr("No live sensors reported", "暂无附加传感器数据"))

            if item.get("utilization_source") == "i915-rc6" and pct is not None:
                gt_map = item.get("rc6_gt_percent") or {}
                gt_txt = " · ".join(f"{k.upper()} {v:.0f}%" for k, v in gt_map.items())
                base_lbl = tr("Whole GPU (includes Waydroid / containers)", "整卡活跃（含 Waydroid 与容器负载）")
                widgets["detail"].set_text(f"{base_lbl} · {gt_txt}" if gt_txt else base_lbl)
            elif item.get("coverage") == "readable-clients" and pct is not None:
                eng = item.get("engine_percent") or {}
                valid_eng = [(k, v) for k, v in eng.items() if v is not None]
                nonzero = [(k, v) for k, v in valid_eng if v >= 0.5]
                shown = (nonzero or valid_eng)[:4]
                eng_txt = " · ".join(f"{k} {v:.0f}%" for k, v in shown)
                base_lbl = tr("Readable clients", "当前用户可读客户端")
                widgets["detail"].set_text(f"{base_lbl} · {eng_txt}" if eng_txt else gpu_activity_text(item))
            else:
                widgets["detail"].set_text(gpu_activity_text(item))

    def refresh_system_info(self):
        if not self.alive or getattr(self, "system_info_busy", None) is None:
            return
        if self.system_info_busy or not self.page_visible("monitor"):
            return
        self.system_info_busy = True
        refresh_button = getattr(self, "system_refresh_button", None)
        if refresh_button is not None:
            refresh_button.set_sensitive(False)

        def read():
            from system_info import collect, plain_text
            rows, outputs = collect()
            return rows, plain_text(rows), self.describe_outputs(outputs)

        def done(result):
            rows, text_val, display = result
            self.system_info_busy = False
            if refresh_button is not None:
                refresh_button.set_sensitive(True)
            self.system_detail.set_text(text_val)
            self.populate_system_specs(rows)
            self.display_detail.set_text(display)

        def failed(error):
            self.system_info_busy = False
            if refresh_button is not None:
                refresh_button.set_sensitive(True)
            self.system_detail.set_text(tr("Unavailable", "不可用") + f"\n{error}")

        self.work(read, done, failed)

    def populate_system_specs(self, rows):
        for child in self.system_specs.get_children():
            self.system_specs.remove(child)
            child.destroy()
        for index, (key, value) in enumerate(rows):
            key_label = label(key, "spec-key", localize=False)
            key_label.set_size_request(130 if self.panel_width >= 1200 else 104, -1)
            value_label = label(value, "spec-value", wrap=True, localize=False)
            value_label.set_hexpand(True)
            value_label.set_max_width_chars(56 if self.panel_width >= 1200 else 36)
            value_label.set_selectable(True)
            self.system_specs.attach(key_label, 0, index, 1, 1)
            self.system_specs.attach(value_label, 1, index, 1, 1)
        self.system_specs.show_all()

    def copy_system_info(self):
        content = self.system_detail.get_text()
        copy_to_clipboard(self, content, tr("System information copied", "系统信息已复制"))

    @staticmethod
    def describe_outputs(outputs):
        if not isinstance(outputs, dict) or not outputs:
            return tr("Display information unavailable", "无法读取屏幕信息")
        descriptions = []
        for name, output in outputs.items():
            if not isinstance(output, dict):
                continue
            modes = output.get("modes") or []
            current = output.get("current_mode")
            detail = tr("Off", "已关闭")
            if isinstance(current, int) and 0 <= current < len(modes):
                mode = modes[current]
                detail = f"{mode.get('width', '?')} × {mode.get('height', '?')}"
                refresh = mode.get("refresh_rate")
                if isinstance(refresh, (int, float)):
                    detail += f" · {refresh / 1000:g} Hz"
            logical = output.get("logical") or {}
            if logical.get("scale") is not None:
                detail += f" · {logical['scale']:g}×"
            descriptions.append(f"{name} · {output.get('model') or output.get('make') or 'Display'}\n{detail}")
        return "\n\n".join(descriptions) or tr("No displays", "未检测到屏幕")
