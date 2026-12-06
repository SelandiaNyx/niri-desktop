"""Per-application audio routing, foreground quick controls, and live stream mixer.

Polling updates widgets in place using snapshot-diffed combos so drags, mixer
changes, and open device dropdowns are never disrupted.
"""
from __future__ import annotations

import logging

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk, Pango

from _panel_runtime import TimerBag, guarded, set_badge, set_combo_choices, widget_alive
import audio_backend
from control_widgets import pack, status_badge, style, wrap_label
from i18n import tr
from system_controls import text

_LOG = logging.getLogger(__name__)
_DEFAULT_CHOICE_ID = ""


def _resolve_stream_icon(icon_name: str, kind: str) -> Gtk.Image:
    """Return a 16px Gtk.Image using themed app icon when available, else safe symbolic."""
    fallback = "audio-volume-high-symbolic" if kind == "sink-input" else "audio-input-microphone-symbolic"
    chosen = fallback
    if isinstance(icon_name, str) and icon_name.strip():
        candidate = icon_name.strip()
        try:
            theme = Gtk.IconTheme.get_default()
            if theme is not None and theme.has_icon(candidate):
                chosen = candidate
        except (TypeError, RuntimeError) as exc:
            _LOG.debug("Icon theme lookup failed for %s: %s", candidate, exc)
    image = Gtk.Image.new_from_icon_name(chosen, Gtk.IconSize.MENU)
    image.set_pixel_size(16)
    image.set_valign(Gtk.Align.CENTER)
    return image


def _device_choice_title(device: dict, *, show_default_tag: bool = True) -> str:
    title = str(device.get("description") or device.get("name") or "")
    if device.get("offline"):
        title += tr(" · Offline", " · 已断开")
    elif device.get("availability") == "unavailable" or device.get("available") is False:
        title += tr(" · Disconnected", " · 未连接")
    elif device.get("kind") == "monitor":
        title += tr(" · Monitor", " · 回录")
    elif device.get("kind") == "virtual":
        title += tr(" · Virtual", " · 虚拟")
    elif device.get("kind") == "pro":
        title += tr(" · Pro channel", " · 专业通道")
    if show_default_tag and device.get("is_default"):
        title += tr(" · Default", " · 默认")
    return title


class ApplicationAudioControls(Gtk.Box):
    """Per-app output/input device router with foreground quick card and saved rules."""

    def __init__(self, panel):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        self.panel = panel
        self.entries: dict[tuple, dict] = {}
        self.rule_entries: dict[str, dict] = {}
        self._timers = TimerBag(getattr(panel, "pending", None))
        self._syncing = False
        self._busy_ops = 0
        self._manual_target_key: str | None = None
        self._targets_by_key: dict[str, dict] = {}
        self._draft_targets: dict[str, dict[str, str]] = {}
        self._last_sinks: list[dict] = []
        self._last_sources: list[dict] = []
        self._last_all_sinks: list[dict] = []
        self._last_all_sources: list[dict] = []
        self._last_default_sink = ""
        self._last_default_source = ""
        self._last_windows: list[dict] = []
        self._last_foreground: dict | None = None
        self._last_focus_status = ""
        self._last_rules: dict[str, dict] = {}
        self._last_streams: list[dict] = []
        self._include_unavailable = False
        self._include_monitors = False

        style(self, "card")
        style(self, "application-audio")

        # Top header strip
        header = pack(self, Gtk.Box(spacing=8))
        header.set_valign(Gtk.Align.CENTER)
        title_lbl = pack(header, text(tr("Application audio routing", "应用音频与设备路由"), "section-title"), True)
        title_lbl.set_valign(Gtk.Align.CENTER)
        self.summary_badge = status_badge(tr("0 active", "0 路活跃"), "info")
        pack(header, self.summary_badge)
        self.refresh_fg_btn = style(Gtk.Button(label=tr("Refresh window", "刷新前台")), "small-button")
        self.refresh_fg_btn.set_tooltip_text(
            tr("Re-detect active Niri window and audio streams", "重新检测当前前台窗口与应用音频流")
        )
        self.refresh_fg_btn.connect("clicked", lambda *_: self._trigger_refresh())
        pack(header, self.refresh_fg_btn)

        self.notice = pack(self, wrap_label(
            tr("Reading playback and recording streams…", "正在读取播放与录音应用…"), "hint"
        ))

        # 1. Foreground app quick routing card
        self._build_foreground_card()

        # 2 & 3. Stream sections container (kept as self.rows for API compatibility)
        self.rows = pack(self, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12))
        self._build_stream_sections()

        # 4. Saved per-app device rules section
        self._build_rules_section()

        self.connect("destroy", self.cleanup)

    def _make_combo(self, *, max_chars: int = 24) -> Gtk.ComboBoxText:
        combo = Gtk.ComboBoxText()
        combo.set_hexpand(True)
        for renderer in combo.get_cells():
            if isinstance(renderer, Gtk.CellRendererText):
                renderer.set_property("ellipsize", Pango.EllipsizeMode.END)
                renderer.set_property("max-width-chars", max_chars)
        popup_cb = getattr(self.panel, "audio_popup_changed", None)
        if callable(popup_cb):
            combo.connect("notify::popup-shown", popup_cb)
        return combo

    def _protect_scroll(self, widget: Gtk.Widget) -> None:
        guard_fn = getattr(self.panel, "protect_scroll_controls", None)
        if callable(guard_fn):
            guard_fn(widget)

    def _build_foreground_card(self) -> None:
        self.fg_card = pack(self, style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8), "audio-fg-card"))

        fg_head = pack(self.fg_card, Gtk.Box(spacing=8))
        fg_head.set_valign(Gtk.Align.CENTER)
        fg_icon = _resolve_stream_icon("focus-windows-symbolic", "sink-input")
        pack(fg_head, fg_icon)
        fg_title = pack(fg_head, text(tr("Foreground app quick routing", "前台应用快捷路由"), "control-label"), True)
        fg_title.set_valign(Gtk.Align.CENTER)
        self.fg_badge = status_badge(tr("No window", "未检测到窗口"), "")
        pack(fg_head, self.fg_badge)

        target_row = pack(self.fg_card, Gtk.Box(spacing=8))
        target_row.set_valign(Gtk.Align.CENTER)
        target_lbl = text(tr("Target app", "目标应用"), "hint")
        target_lbl.set_valign(Gtk.Align.CENTER)
        pack(target_row, target_lbl)
        self.fg_window_combo = pack(target_row, self._make_combo(max_chars=34), True)
        self.fg_window_combo.connect("changed", self._on_fg_window_changed)

        self.fg_meta = pack(self.fg_card, wrap_label(
            tr("Open an application window or start audio playback to configure dedicated devices.",
               "打开任意应用窗口或播放音频后，可在此单独指定输出与麦克风设备。"),
            "hint",
        ))

        grid = Gtk.Grid(column_spacing=12, row_spacing=4, column_homogeneous=True)
        grid.set_hexpand(True)
        pack(self.fg_card, grid)

        out_lbl = text(tr("Output device (playback)", "输出设备（播放）"), "hint")
        in_lbl = text(tr("Input device (microphone)", "输入设备（麦克风）"), "hint")
        self.fg_output_combo = self._make_combo(max_chars=24)
        self.fg_input_combo = self._make_combo(max_chars=24)
        self.fg_output_combo.connect("changed", lambda c: self._on_fg_device_changed("sink", c))
        self.fg_input_combo.connect("changed", lambda c: self._on_fg_device_changed("source", c))
        grid.attach(out_lbl, 0, 0, 1, 1)
        grid.attach(in_lbl, 1, 0, 1, 1)
        grid.attach(self.fg_output_combo, 0, 1, 1, 1)
        grid.attach(self.fg_input_combo, 1, 1, 1, 1)

        actions = pack(self.fg_card, Gtk.Box(spacing=8))
        actions.set_valign(Gtk.Align.CENTER)
        self.fg_remember = Gtk.CheckButton.new_with_label(
            tr("Remember rule for this app", "记住此应用规则")
        )
        self.fg_remember.set_tooltip_text(
            tr("Auto-route this application whenever it starts playing or recording (even before streams open)",
               "保存持久规则：应用每次启动播放或录音时自动路由至指定设备（无活跃流时也可预先配置）")
        )
        self.fg_remember.connect("toggled", self._on_fg_remember_toggled)
        pack(actions, self.fg_remember, True)

        self.fg_reset_btn = style(Gtk.Button(label=tr("Follow system default", "恢复跟随默认")), "small-button")
        self.fg_reset_btn.set_tooltip_text(
            tr("Move active streams of this app back to system defaults and clear any saved rule",
               "将该应用当前活跃的播放与录音流切回系统默认设备，并清除已保存规则")
        )
        self.fg_reset_btn.connect("clicked", lambda *_: self._on_fg_reset_clicked())
        pack(actions, self.fg_reset_btn)
        self._protect_scroll(self.fg_card)

    def _build_stream_sections(self) -> None:
        # Playback (sink-input) section
        self.output_section = pack(
            self.rows, style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8), "audio-section-box")
        )
        out_head = pack(self.output_section, Gtk.Box(spacing=8))
        pack(out_head, text(tr("Application output (playback)", "应用输出（播放流）"), "control-label"), True)
        self.output_count_badge = status_badge("0", "")
        pack(out_head, self.output_count_badge)
        self.output_empty = pack(self.output_section, wrap_label(
            tr("No active playback streams.", "当前没有正在播放的应用音频流。"), "hint"
        ))
        self.output_empty.set_no_show_all(True)
        self.output_rows = pack(self.output_section, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8))

        # Recording / capture (source-output) section
        self.input_section = pack(
            self.rows, style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8), "audio-section-box")
        )
        in_head = pack(self.input_section, Gtk.Box(spacing=8))
        pack(in_head, text(tr("Application input (recording / microphone)", "应用输入（录音/麦克风流）"), "control-label"), True)
        self.input_count_badge = status_badge("0", "")
        pack(in_head, self.input_count_badge)
        self.input_empty = pack(self.input_section, wrap_label(
            tr("No application is currently recording from a microphone.",
               "当前没有应用正在使用麦克风或录音。"),
            "hint",
        ))
        self.input_empty.set_no_show_all(True)
        self.input_rows = pack(self.input_section, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8))

    def _build_rules_section(self) -> None:
        self.rules_section = pack(
            self, style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8), "audio-section-box")
        )
        head = pack(self.rules_section, Gtk.Box(spacing=8))
        head.set_valign(Gtk.Align.CENTER)
        pack(head, text(tr("Saved application device rules", "已保存的应用设备规则"), "control-label"), True)
        self.rules_count_badge = status_badge("0", "")
        pack(head, self.rules_count_badge)
        self.rules_apply_btn = style(Gtk.Button(label=tr("Apply now", "立即应用")), "small-button")
        self.rules_apply_btn.set_tooltip_text(
            tr("Re-apply all saved rules to currently active matching streams",
               "立即将所有已保存规则重新应用到当前活跃的匹配音频流")
        )
        self.rules_apply_btn.connect("clicked", lambda *_: self._on_apply_all_rules())
        self.rules_apply_btn.set_no_show_all(True)
        pack(head, self.rules_apply_btn)

        self.rules_empty = pack(self.rules_section, wrap_label(
            tr("No saved app routing rules yet. Enable Remember on any app above to persist its devices.",
               "尚未保存应用设备规则。在上方任意应用勾选「记住」即可持久生效。"),
            "hint",
        ))
        self.rules_empty.set_no_show_all(True)
        self.rules_rows = pack(self.rules_section, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4))

    def all_combos(self) -> list[Gtk.ComboBoxText]:
        combos = [self.fg_window_combo, self.fg_output_combo, self.fg_input_combo]
        for row in self.entries.values():
            combo = row.get("device_combo")
            if combo is not None:
                combos.append(combo)
        for row in self.rule_entries.values():
            for key in ("output_combo", "input_combo"):
                combo = row.get(key)
                if combo is not None:
                    combos.append(combo)
        return combos

    def has_open_popup(self) -> bool:
        for combo in self.all_combos():
            if widget_alive(combo):
                try:
                    if combo.get_property("popup-shown"):
                        return True
                except (TypeError, RuntimeError):
                    continue
        return False

    def cleanup(self, *_):
        self._timers.cancel_all()
        for row in self.entries.values():
            self.cancel_timer(row)

    def cancel_timer(self, row):
        source = row.pop("timer", None)
        if source is not None:
            pending = getattr(self.panel, "pending", None)
            if pending is None or source in pending:
                try:
                    GLib.source_remove(source)
                except (TypeError, ValueError):
                    pass
            if pending is not None:
                pending.discard(source)

    def _trigger_refresh(self) -> None:
        refresh_fn = getattr(self.panel, "refresh_audio", None)
        if callable(refresh_fn):
            refresh_fn()

    def _feedback(self, message: str, error: bool = False) -> None:
        fb = getattr(self.panel, "feedback", None)
        if callable(fb):
            fb(message, error)

    def _mark_override(self, stream_key: tuple) -> None:
        fn = getattr(self.panel, "mark_audio_manual_override", None)
        if callable(fn):
            fn(stream_key)

    def _clear_overrides(self, app_key: str | None = None) -> None:
        fn = getattr(self.panel, "clear_audio_manual_overrides", None)
        if callable(fn):
            fn(app_key)

    def _default_description(self, kind: str) -> str:
        default_name = self._last_default_sink if kind == "sink" else self._last_default_source
        if not default_name:
            return ""
        pool = (self._last_all_sinks or self._last_sinks) if kind == "sink" else (self._last_all_sources or self._last_sources)
        for dev in pool:
            if dev.get("name") == default_name:
                return str(dev.get("description") or default_name)
        return default_name

    def _device_combo_rows(
        self,
        kind: str,
        *,
        current_name: str = "",
        pinned_name: str = "",
    ) -> list[tuple[str, str]]:
        default_desc = self._default_description(kind)
        if default_desc:
            short = default_desc if len(default_desc) <= 24 else default_desc[:23] + "…"
            default_label = tr(f"Follow default ({short})", f"跟随系统默认（{short}）")
        else:
            default_label = tr("Follow system default", "跟随系统默认")
        rows: list[tuple[str, str]] = [(_DEFAULT_CHOICE_ID, default_label)]
        all_pool = self._last_all_sinks if kind == "sink" else self._last_all_sources
        vis_pool = self._last_sinks if kind == "sink" else self._last_sources
        devices = audio_backend.selectable_devices(
            all_pool if all_pool else None,
            vis_pool,
            kind=kind,
            include_unavailable=self._include_unavailable,
            include_monitors=self._include_monitors,
            current_device_name=current_name,
            pinned_device_name=pinned_name,
        )
        for dev in devices:
            rows.append((dev["name"], _device_choice_title(dev)))
        return rows

    def _stream_app_key(self, stream: dict) -> str:
        for candidate in (stream.get("matched_app_key"), stream.get("app_key")):
            if isinstance(candidate, str) and candidate:
                return candidate
        return audio_backend.normalize_app_key(
            app_id=str(stream.get("app_id") or ""),
            binary=str(stream.get("binary") or ""),
            name=str(stream.get("name") or ""),
        )

    def _stream_rule_aliases(self, stream: dict) -> list[str]:
        aliases: list[str] = []
        for candidate in (stream.get("app_id"), stream.get("binary"), stream.get("name")):
            if isinstance(candidate, str) and candidate.strip():
                aliases.append(candidate.strip())
        return aliases

    def _update_foreground_card(self) -> None:
        targets: list[dict] = []
        by_key: dict[str, dict] = {}
        fg = self._last_foreground
        fg_key = (fg.get("app_key") or "") if isinstance(fg, dict) else ""

        for win in self._last_windows:
            key = win.get("app_key") or f"win-{win.get('id', 0)}"
            if key in by_key:
                by_key[key]["window_count"] += 1
                continue
            is_fg = bool(fg is not None and (win.get("id") == fg.get("id") or (fg_key and key == fg_key)))
            entry = {
                "key": key,
                "label": win.get("label") or win.get("app_id") or win.get("title") or key,
                "short_label": (win.get("app_id") or win.get("label") or key),
                "window": win,
                "is_fg": is_fg,
                "is_focused": bool(win.get("is_focused")),
                "source": "window",
                "window_count": 1,
                "aliases": [x for x in (win.get("app_id"), win.get("binary")) if x],
            }
            by_key[key] = entry
            targets.append(entry)

        for stream in self._last_streams:
            key = self._stream_app_key(stream)
            if not key or key in by_key:
                continue
            entry = {
                "key": key,
                "label": stream.get("name") or key,
                "short_label": stream.get("name") or key,
                "window": None,
                "is_fg": bool(stream.get("is_foreground")),
                "is_focused": False,
                "source": "stream",
                "window_count": 0,
                "aliases": self._stream_rule_aliases(stream),
            }
            by_key[key] = entry
            targets.append(entry)

        self._targets_by_key = by_key

        if self._manual_target_key and self._manual_target_key not in by_key:
            self._manual_target_key = None

        combo_rows: list[tuple[str, str]] = []
        for item in targets:
            title = item["label"]
            if item["window_count"] > 1:
                title += tr(f" ({item['window_count']} windows)", f"（{item['window_count']} 个窗口）")
            if item["is_fg"]:
                tag = tr("Active", "当前前台") if item["is_focused"] else tr("Recent", "最近前台")
                title = f"★ {title} · {tag}"
            elif item["source"] == "stream":
                title += tr(" · Background audio", " · 后台音频")
            combo_rows.append((item["key"], title))

        with guarded(self, "_syncing"):
            if not combo_rows:
                set_combo_choices(
                    self.fg_window_combo,
                    [(_DEFAULT_CHOICE_ID, tr("No open windows or active audio apps", "未检测到打开的窗口或音频应用"))],
                    preferred=_DEFAULT_CHOICE_ID,
                )
                self.fg_window_combo.set_sensitive(False)
                out_rows = self._device_combo_rows("sink")
                in_rows = self._device_combo_rows("source")
                set_combo_choices(self.fg_output_combo, out_rows, preferred=_DEFAULT_CHOICE_ID)
                set_combo_choices(self.fg_input_combo, in_rows, preferred=_DEFAULT_CHOICE_ID)
                self.fg_output_combo.set_sensitive(False)
                self.fg_input_combo.set_sensitive(False)
                self.fg_remember.set_active(False)
                self.fg_remember.set_sensitive(False)
                self.fg_reset_btn.set_sensitive(False)
                if self._last_focus_status == "unavailable":
                    set_badge(self.fg_badge, tr("Niri unavailable", "Niri 不可用"), "warn")
                    self.fg_meta.set_text(tr(
                        "Cannot query Niri windows in this session. Start audio playback in an app to route it below.",
                        "当前会话无法查询 Niri 窗口；应用开始播放或录音后仍可在下方单独配置设备。",
                    ))
                else:
                    set_badge(self.fg_badge, tr("No window", "未检测到窗口"), "")
                    self.fg_meta.set_text(tr(
                        "Open an application window or start audio playback to configure dedicated devices.",
                        "打开任意应用窗口或播放音频后，可在此单独指定输出与麦克风设备。",
                    ))
                return

            preferred_key = self._manual_target_key or targets[0]["key"]
            selected_key = set_combo_choices(self.fg_window_combo, combo_rows, preferred=preferred_key)
            self.fg_window_combo.set_sensitive(True)
            target = by_key.get(selected_key or "") or targets[0]
            app_key = target["key"]
            win = target["window"]

            if self._manual_target_key and not target["is_fg"]:
                set_badge(self.fg_badge, tr("Selected", "已手动选择"), "warn")
            elif target["is_fg"] and target["is_focused"]:
                set_badge(self.fg_badge, tr("Focused", "当前前台"), "info")
            elif target["is_fg"]:
                set_badge(self.fg_badge, tr("Recent active", "最近前台"), "ok")
            else:
                set_badge(self.fg_badge, tr("Audio app", "音频应用"), "")

            matched_out, matched_in = self._matching_streams_for_target(target)
            matched_rule = audio_backend.find_matching_route(
                {
                    "app_key": app_key,
                    "app_id": win.get("app_id", "") if win else "",
                    "binary": win.get("binary", "") if win else "",
                    "name": target["short_label"],
                },
                self._last_rules,
            )
            rule_key, rule = matched_rule if matched_rule is not None else (app_key, None)
            has_rule = rule is not None
            pinned_out = (rule.get("output_sink") or "") if rule else ""
            pinned_in = (rule.get("input_source") or "") if rule else ""
            draft = self._draft_targets.get(app_key, {})

            cur_out = matched_out[0].get("device_name", "") if matched_out else ""
            cur_in = matched_in[0].get("device_name", "") if matched_in else ""

            chosen_out = (
                pinned_out if pinned_out
                else (cur_out if (cur_out and cur_out != self._last_default_sink) else draft.get("output_sink", _DEFAULT_CHOICE_ID))
            )
            chosen_in = (
                pinned_in if pinned_in
                else (cur_in if (cur_in and cur_in != self._last_default_source) else draft.get("input_source", _DEFAULT_CHOICE_ID))
            )

            out_rows = self._device_combo_rows("sink", current_name=cur_out, pinned_name=pinned_out)
            in_rows = self._device_combo_rows("source", current_name=cur_in, pinned_name=pinned_in)
            set_combo_choices(self.fg_output_combo, out_rows, preferred=chosen_out, fallback=_DEFAULT_CHOICE_ID)
            set_combo_choices(self.fg_input_combo, in_rows, preferred=chosen_in, fallback=_DEFAULT_CHOICE_ID)

            has_sinks = len(out_rows) > 1
            has_sources = len(in_rows) > 1
            self.fg_output_combo.set_sensitive(has_sinks)
            self.fg_input_combo.set_sensitive(has_sources)
            self.fg_remember.set_active(has_rule)
            self.fg_remember.set_sensitive(bool(app_key) and (has_sinks or has_sources or has_rule))

            non_default_active = (
                any(s.get("device_name") and s.get("device_name") != self._last_default_sink for s in matched_out)
                or any(s.get("device_name") and s.get("device_name") != self._last_default_source for s in matched_in)
            )
            has_draft = bool(draft.get("output_sink") or draft.get("input_source"))
            self.fg_reset_btn.set_sensitive(has_rule or non_default_active or has_draft)

            out_n, in_n = len(matched_out), len(matched_in)
            if out_n or in_n:
                meta = tr(
                    f"Active streams: {out_n} playback · {in_n} recording",
                    f"活跃音频流：{out_n} 路播放 · {in_n} 路录音",
                )
                if has_rule:
                    meta += tr(f" · Rule saved ({rule_key})", f" · 已保存规则（{rule_key}）")
            elif has_rule:
                meta = tr(
                    f"No active streams yet — saved rule ({rule_key}) will auto-route when audio starts.",
                    f"暂无活跃音频流 — 已保存规则（{rule_key}），开始播放或录音时将自动切换。",
                )
            elif has_draft:
                meta = tr(
                    "No active streams yet — check Remember below to save this selection for automatic routing.",
                    "暂无活跃音频流 — 勾选下方「记住此应用规则」即可在启动播放/录音时自动生效。",
                )
            else:
                meta = tr(
                    "No active streams yet — pick devices and check Remember to pre-configure before audio starts.",
                    "暂无活跃音频流 — 可提前选择设备并勾选「记住此应用规则」，启动音频后自动路由。",
                )
            self.fg_meta.set_text(meta)
            tip = target["label"]
            if win and win.get("title"):
                tip = f"{win.get('app_id') or app_key}\n{win['title']}"
            self.fg_window_combo.set_tooltip_text(tip)

    def _matching_streams_for_target(self, target: dict) -> tuple[list[dict], list[dict]]:
        win = target.get("window")
        app_key = target.get("key", "")
        aliases = target.get("aliases") or ()
        cache: dict[int, tuple[int, ...]] = {}
        outs: list[dict] = []
        ins: list[dict] = []
        for s in self._last_streams:
            if audio_backend._stream_matches_app(s, app_key, window=win, aliases=aliases, ancestor_cache=cache):
                if s.get("kind") == "sink-input":
                    outs.append(s)
                elif s.get("kind") == "source-output":
                    ins.append(s)
        return outs, ins

    def _selected_fg_target(self) -> dict | None:
        key = self.fg_window_combo.get_active_id()
        if not key:
            return None
        return self._targets_by_key.get(key)

    def _on_fg_window_changed(self, combo: Gtk.ComboBoxText) -> None:
        if self._syncing:
            return
        chosen = combo.get_active_id() or ""
        if not chosen or chosen not in self._targets_by_key:
            return
        entry = self._targets_by_key[chosen]
        self._manual_target_key = None if entry.get("is_fg") else chosen
        self._update_foreground_card()

    def _on_fg_device_changed(self, kind: str, combo: Gtk.ComboBoxText) -> None:
        if self._syncing:
            return
        target = self._selected_fg_target()
        if target is None:
            return
        app_key = target["key"]
        device_name = combo.get_active_id() or ""
        remember = self.fg_remember.get_active()
        win = target.get("window")
        label_str = target.get("short_label") or target.get("label") or app_key
        aliases = list(target.get("aliases") or ())
        matched_out, matched_in = self._matching_streams_for_target(target)
        matched_streams = matched_out if kind == "sink" else matched_in

        existing = audio_backend.find_matching_route(
            {"app_key": app_key, "app_id": win.get("app_id", "") if win else "", "name": label_str},
            self._last_rules,
        )
        effective_key = existing[0] if existing is not None else app_key

        # Idle window without Remember enabled: hold selection in draft so combo never snaps back unexpectedly.
        if not matched_streams and not remember:
            draft = self._draft_targets.setdefault(app_key, {})
            field = "output_sink" if kind == "sink" else "input_source"
            if device_name:
                draft[field] = device_name
            else:
                draft.pop(field, None)
            if not draft:
                self._draft_targets.pop(app_key, None)
            self._update_foreground_card()
            if device_name:
                self._feedback(tr(
                    f"{label_str} has no active streams; check Remember to auto-route when audio starts.",
                    f"{label_str} 当前无活跃音频流；勾选「记住此应用规则」即可在启动音频时自动切换。",
                ))
            return

        if remember:
            self._clear_overrides(effective_key)
            self._draft_targets.pop(app_key, None)
        else:
            for s in matched_streams:
                self._mark_override((s["kind"], s["index"], tuple(s.get("identity") or ())))

        def task():
            if kind == "sink":
                return audio_backend.set_app_output_device(
                    effective_key,
                    device_name or None,
                    label=label_str,
                    remember=remember,
                    window=win,
                    aliases=aliases,
                )
            return audio_backend.set_app_input_device(
                effective_key,
                device_name or None,
                label=label_str,
                remember=remember,
                window=win,
                aliases=aliases,
            )

        def done(res):
            if res.get("errors"):
                self._feedback(res["errors"][0], True)
            elif res.get("moved", 0) > 0:
                if remember and device_name:
                    self._feedback(tr(
                        f"Routed {label_str} ({res['moved']}) and saved rule.",
                        f"已切换 {label_str} 的 {res['moved']} 路音频流并保存规则。",
                    ))
                elif not device_name:
                    self._feedback(tr(
                        f"Restored {label_str} ({res['moved']}) to system default.",
                        f"已将 {label_str} 的 {res['moved']} 路音频流切回系统默认。",
                    ))
                else:
                    self._feedback(tr(
                        f"Routed {label_str} ({res['moved']} stream).",
                        f"已切换 {label_str} 的 {res['moved']} 路音频流。",
                    ))
            elif remember:
                if device_name:
                    self._feedback(tr(
                        f"Saved rule for {label_str}; will auto-route when audio starts.",
                        f"已记住 {label_str} 的设备规则，启动音频后将自动切换。",
                    ))
                else:
                    self._feedback(tr(
                        f"Updated saved rule for {label_str}.",
                        f"已更新 {label_str} 的设备规则。",
                    ))
            self._trigger_refresh()

        self.panel.work(task, done, lambda err: (self._feedback(str(err), True), self._trigger_refresh()), commit=True)

    def _on_fg_remember_toggled(self, check: Gtk.CheckButton) -> None:
        if self._syncing:
            return
        target = self._selected_fg_target()
        if target is None:
            return
        app_key = target["key"]
        win = target.get("window")
        label_str = target.get("short_label") or target.get("label") or app_key
        aliases = list(target.get("aliases") or ())
        existing = audio_backend.find_matching_route(
            {"app_key": app_key, "app_id": win.get("app_id", "") if win else "", "name": label_str},
            self._last_rules,
        )
        effective_key = existing[0] if existing is not None else app_key

        if check.get_active():
            out_dev = self.fg_output_combo.get_active_id() or ""
            in_dev = self.fg_input_combo.get_active_id() or ""
            if not out_dev and not in_dev:
                matched_out, matched_in = self._matching_streams_for_target(target)
                if matched_out and matched_out[0].get("device_name"):
                    out_dev = matched_out[0]["device_name"]
                if matched_in and matched_in[0].get("device_name"):
                    in_dev = matched_in[0]["device_name"]
            if not out_dev and not in_dev:
                with guarded(self, "_syncing"):
                    check.set_active(False)
                self._feedback(tr(
                    "Select an output or input device first to remember a rule.",
                    "请先选择一个输出或输入设备，再勾选记住规则。",
                ))
                return
            self._draft_targets.pop(app_key, None)
            self._clear_overrides(effective_key)
            windows_snap = list(self._last_windows)

            def task():
                routes = audio_backend.save_app_route(
                    effective_key,
                    output_sink=out_dev,
                    input_source=in_dev,
                    label=label_str,
                    aliases=aliases,
                )
                audio_backend.apply_saved_routes(
                    routes=routes,
                    windows=windows_snap,
                    only_app_keys={effective_key},
                )
                return routes

            self.panel.work(
                task,
                lambda _r: (
                    self._feedback(tr(f"Saved routing rule for {label_str}.", f"已记住 {label_str} 的设备规则。")),
                    self._trigger_refresh(),
                ),
                lambda err: (self._feedback(str(err), True), self._trigger_refresh()),
                commit=True,
            )
        else:
            def task():
                return audio_backend.delete_app_route(effective_key)

            self.panel.work(
                task,
                lambda _r: (
                    self._feedback(tr(f"Removed saved rule for {label_str}.", f"已取消记住 {label_str} 的设备规则。")),
                    self._trigger_refresh(),
                ),
                lambda err: (self._feedback(str(err), True), self._trigger_refresh()),
                commit=True,
            )

    def _on_fg_reset_clicked(self) -> None:
        target = self._selected_fg_target()
        if target is None:
            return
        app_key = target["key"]
        win = target.get("window")
        label_str = target.get("short_label") or target.get("label") or app_key
        aliases = list(target.get("aliases") or ())
        existing = audio_backend.find_matching_route(
            {"app_key": app_key, "app_id": win.get("app_id", "") if win else "", "name": label_str},
            self._last_rules,
        )
        effective_key = existing[0] if existing is not None else app_key
        self._draft_targets.pop(app_key, None)
        self._clear_overrides(effective_key)

        def task():
            return audio_backend.reset_app_devices(
                effective_key, window=win, clear_rule=True, aliases=aliases,
            )

        def done(res):
            if res.get("errors"):
                self._feedback(res["errors"][0], True)
            else:
                self._feedback(tr(
                    f"{label_str} now follows system default devices.",
                    f"{label_str} 已恢复跟随系统默认设备。",
                ))
            self._trigger_refresh()

        self.panel.work(task, done, lambda err: (self._feedback(str(err), True), self._trigger_refresh()), commit=True)

    def update(
        self,
        streams,
        errors=(),
        *,
        sinks=None,
        sources=None,
        all_sinks=None,
        all_sources=None,
        default_sink: str = "",
        default_source: str = "",
        windows=None,
        foreground: dict | None = None,
        focus_status: str = "",
        rules: dict[str, dict] | None = None,
        include_unavailable: bool = False,
        include_monitors: bool = False,
    ):
        if sinks is not None:
            self._last_sinks = list(sinks)
        if sources is not None:
            self._last_sources = list(sources)
        if all_sinks is not None:
            self._last_all_sinks = list(all_sinks)
        elif sinks is not None:
            self._last_all_sinks = list(sinks)
        if all_sources is not None:
            self._last_all_sources = list(all_sources)
        elif sources is not None:
            self._last_all_sources = list(sources)
        if default_sink or sinks is not None:
            self._last_default_sink = str(default_sink or "")
        if default_source or sources is not None:
            self._last_default_source = str(default_source or "")
        if windows is not None:
            self._last_windows = list(windows)
        if foreground is not None or windows is not None:
            self._last_foreground = foreground
        if focus_status:
            self._last_focus_status = focus_status
        if rules is not None:
            self._last_rules = dict(rules)
        self._include_unavailable = bool(include_unavailable)
        self._include_monitors = bool(include_monitors)

        stream_list = list(streams or ())
        self._last_streams = stream_list

        keys = set()
        ordered_out: list[tuple] = []
        ordered_in: list[tuple] = []

        for stream in stream_list:
            key = (stream["kind"], stream["index"], tuple(stream["identity"]))
            keys.add(key)
            if key not in self.entries:
                self.entries[key] = self.add_row(key, stream)
            row = self.entries[key]
            # Preserve exact caller dict copy without adding keys (API compatibility).
            row["stream"] = dict(stream)
            row["updating"] = True
            is_output = stream["kind"] == "sink-input"
            direction = tr("Playback", "播放") if is_output else tr("Recording", "录音")
            is_fg = bool(stream.get("is_foreground"))
            is_corked = bool(stream.get("corked"))

            row["title"].set_text(stream["name"])
            media = stream.get("media") or ""
            sub_parts = [direction]
            if media and media != stream["name"]:
                sub_parts.append(media)
            row["subtitle"].set_text(" · ".join(sub_parts))
            dev_desc = stream.get("device_description") or stream.get("device_name") or ""
            tip = f"{stream['name']} · {direction} · #{stream['index']}"
            if dev_desc:
                tip += f"\n{dev_desc}"
            row["widget"].set_tooltip_text(tip)

            ctx = row["widget"].get_style_context()
            if is_fg:
                ctx.add_class("foreground")
            else:
                ctx.remove_class("foreground")
            row["fg_badge"].set_visible(is_fg)
            row["corked_badge"].set_visible(is_corked)

            # Sync device routing combo & pin toggle
            dev_kind = "sink" if is_output else "source"
            default_dev = self._last_default_sink if is_output else self._last_default_source
            current_dev = str(stream.get("device_name") or "")
            matched_rule = audio_backend.find_matching_route(stream, self._last_rules)
            pinned_dev = ""
            if matched_rule is not None:
                pinned_dev = matched_rule[1].get("output_sink" if is_output else "input_source", "")
            combo_rows = self._device_combo_rows(dev_kind, current_name=current_dev, pinned_name=pinned_dev)
            if pinned_dev:
                selected_dev = current_dev if (current_dev and current_dev != pinned_dev) else pinned_dev
            elif current_dev and current_dev != default_dev:
                selected_dev = current_dev
            else:
                selected_dev = _DEFAULT_CHOICE_ID
            set_combo_choices(row["device_combo"], combo_rows, preferred=selected_dev, fallback=_DEFAULT_CHOICE_ID)
            row["device_combo"].set_sensitive(len(combo_rows) > 1 and not row["busy"])

            is_pinned = bool(pinned_dev)
            row["pin"].set_active(is_pinned)
            row["pin"].set_label(tr("Pinned", "已记住") if is_pinned else tr("Remember", "记住"))
            app_key = self._stream_app_key(stream)
            row["pin"].set_sensitive(bool(app_key) and (len(combo_rows) > 1 or is_pinned) and not row["busy"])

            if not row["dragging"] and not row["busy"] and not row["pending"]:
                volume = stream["volume"]
                row["value"].set_text(tr("Unavailable", "不可用") if volume is None else f"{volume:.0f}%")
                if volume is not None:
                    row["scale"].set_value(min(100, volume))
                row["mute"].set_active(stream["mute"] is True)
            row["scale"].set_sensitive(stream["volume"] is not None and stream["volume_writable"])
            row["mute"].set_sensitive(stream["mute"] is not None)
            row["updating"] = False

            sort_key = (0 if is_fg else 1, str(stream["name"]).lower(), stream["index"], key)
            if is_output:
                ordered_out.append(sort_key)
            else:
                ordered_in.append(sort_key)

        for key in list(self.entries):
            if key not in keys:
                row = self.entries.pop(key)
                self.cancel_timer(row)
                row["widget"].destroy()

        ordered_out.sort()
        ordered_in.sort()
        for pos, item in enumerate(ordered_out):
            self.output_rows.reorder_child(self.entries[item[3]]["widget"], pos)
        for pos, item in enumerate(ordered_in):
            self.input_rows.reorder_child(self.entries[item[3]]["widget"], pos)

        out_count = len(ordered_out)
        in_count = len(ordered_in)
        set_badge(self.output_count_badge, str(out_count), "info" if out_count else "")
        set_badge(self.input_count_badge, str(in_count), "info" if in_count else "")
        self.output_empty.set_visible(out_count == 0)
        self.input_empty.set_visible(in_count == 0)

        self._update_foreground_card()
        self._update_rules_section()

        rule_count = len(self._last_rules)
        set_badge(
            self.summary_badge,
            tr(
                f"{out_count} out · {in_count} in · {rule_count} rules",
                f"{out_count} 播放 · {in_count} 录音 · {rule_count} 规则",
            ),
            "info" if (out_count or in_count or rule_count) else "",
        )

        if errors:
            self.notice.set_text("\n".join(errors))
        elif keys:
            self.notice.set_text(tr(
                "Route each app's playback and microphone independently; pin rules to keep preferences automatically.",
                "播放与麦克风流均可单独指定设备与音量；点击「记住」可自动持久生效。",
            ))
        else:
            self.notice.set_text(tr(
                "No active application audio streams.",
                "当前没有应用音频流。",
            ))
        self.rows.show_all()
        self.rules_rows.show_all()

    def _update_rules_section(self) -> None:
        rules = self._last_rules
        rule_keys = sorted(rules.keys(), key=lambda k: (str(rules[k].get("label", k)).lower(), k))
        active_set = set(rule_keys)

        for key in list(self.rule_entries):
            if key not in active_set:
                entry = self.rule_entries.pop(key)
                entry["widget"].destroy()

        all_sinks = self._last_all_sinks or self._last_sinks
        all_sources = self._last_all_sources or self._last_sources

        for pos, key in enumerate(rule_keys):
            rule = rules[key]
            if key not in self.rule_entries:
                self.rule_entries[key] = self._add_rule_row(key)
            entry = self.rule_entries[key]
            entry["updating"] = True
            label_str = str(rule.get("label") or key)
            entry["title"].set_text(label_str)
            entry["key_label"].set_text(key if label_str.lower() != key.lower() else "")
            entry["key_label"].set_visible(label_str.lower() != key.lower())

            out_sink = str(rule.get("output_sink") or "")
            in_source = str(rule.get("input_source") or "")

            out_st = audio_backend.device_status_for_rule(out_sink, all_sinks)
            in_st = audio_backend.device_status_for_rule(in_source, all_sources)
            self._apply_rule_status_badge(entry["out_badge"], tr("Out", "输出"), out_st)
            self._apply_rule_status_badge(entry["in_badge"], tr("In", "输入"), in_st)

            out_rows = self._device_combo_rows("sink", pinned_name=out_sink)
            in_rows = self._device_combo_rows("source", pinned_name=in_source)
            set_combo_choices(entry["output_combo"], out_rows, preferred=out_sink, fallback=_DEFAULT_CHOICE_ID)
            set_combo_choices(entry["input_combo"], in_rows, preferred=in_source, fallback=_DEFAULT_CHOICE_ID)
            entry["output_combo"].set_sensitive(len(out_rows) > 1 or bool(out_sink))
            entry["input_combo"].set_sensitive(len(in_rows) > 1 or bool(in_source))
            entry["updating"] = False
            self.rules_rows.reorder_child(entry["widget"], pos)

        count = len(rule_keys)
        set_badge(self.rules_count_badge, str(count), "ok" if count else "")
        self.rules_empty.set_visible(count == 0)
        self.rules_apply_btn.set_visible(count > 0)
        self.rules_apply_btn.set_sensitive(count > 0 and bool(self._last_streams))

    @staticmethod
    def _apply_rule_status_badge(badge: Gtk.Label, prefix: str, state: str) -> None:
        if state == "online":
            set_badge(badge, f"{prefix}: " + tr("Online", "在线"), "ok")
        elif state in ("disconnected", "offline"):
            set_badge(badge, f"{prefix}: " + tr("Disconnected", "已断开"), "warn")
        else:
            set_badge(badge, f"{prefix}: " + tr("Default", "默认"), "")

    def _add_rule_row(self, rule_key: str) -> dict:
        widget = pack(self.rules_rows, style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6), "data-row"))
        style(widget, "audio-rule-row")

        top = pack(widget, Gtk.Box(spacing=6))
        top.set_valign(Gtk.Align.CENTER)
        title = pack(top, text(rule_key, "control-label"))
        title.set_ellipsize(Pango.EllipsizeMode.END)
        title.set_max_width_chars(24)
        key_label = pack(top, text("", "hint"), True)
        key_label.set_ellipsize(Pango.EllipsizeMode.END)
        key_label.set_max_width_chars(22)
        key_label.set_no_show_all(True)
        out_badge = pack(top, status_badge("", ""))
        in_badge = pack(top, status_badge("", ""))
        delete_btn = style(Gtk.Button(label=tr("Delete", "删除")), "small-button")
        delete_btn.set_tooltip_text(tr("Remove saved device rule", "删除此应用设备规则"))
        pack(top, delete_btn)

        grid = Gtk.Grid(column_spacing=10, row_spacing=2, column_homogeneous=True)
        grid.set_hexpand(True)
        pack(widget, grid)
        out_combo = self._make_combo(max_chars=22)
        in_combo = self._make_combo(max_chars=22)
        grid.attach(text(tr("Output", "输出"), "hint"), 0, 0, 1, 1)
        grid.attach(text(tr("Input", "输入"), "hint"), 1, 0, 1, 1)
        grid.attach(out_combo, 0, 1, 1, 1)
        grid.attach(in_combo, 1, 1, 1, 1)

        entry = {
            "widget": widget,
            "title": title,
            "key_label": key_label,
            "out_badge": out_badge,
            "in_badge": in_badge,
            "output_combo": out_combo,
            "input_combo": in_combo,
            "delete_btn": delete_btn,
            "updating": False,
        }
        out_combo.connect("changed", lambda c: self._on_rule_combo_changed(rule_key, "sink", c))
        in_combo.connect("changed", lambda c: self._on_rule_combo_changed(rule_key, "source", c))
        delete_btn.connect("clicked", lambda *_: self._on_rule_delete(rule_key))
        self._protect_scroll(widget)
        return entry

    def _on_rule_combo_changed(self, rule_key: str, kind: str, combo: Gtk.ComboBoxText) -> None:
        entry = self.rule_entries.get(rule_key)
        if entry is None or entry["updating"]:
            return
        value = combo.get_active_id() or ""
        self._clear_overrides(rule_key)
        windows_snap = list(self._last_windows)

        def task():
            kw = {"output_sink": value} if kind == "sink" else {"input_source": value}
            routes = audio_backend.save_app_route(rule_key, **kw)
            if rule_key in routes:
                audio_backend.apply_saved_routes(
                    routes=routes,
                    windows=windows_snap,
                    only_app_keys={rule_key},
                )
            return routes

        self.panel.work(
            task,
            lambda _r: (
                self._feedback(tr(f"Updated rule for {rule_key}.", f"已更新 {rule_key} 的设备规则。")),
                self._trigger_refresh(),
            ),
            lambda err: (self._feedback(str(err), True), self._trigger_refresh()),
            commit=True,
        )

    def _on_rule_delete(self, rule_key: str) -> None:
        self._clear_overrides(rule_key)
        self.panel.work(
            lambda: audio_backend.delete_app_route(rule_key),
            lambda _r: (
                self._feedback(tr(f"Deleted rule for {rule_key}.", f"已删除 {rule_key} 的设备规则。")),
                self._trigger_refresh(),
            ),
            lambda err: (self._feedback(str(err), True), self._trigger_refresh()),
            commit=True,
        )

    def _on_apply_all_rules(self) -> None:
        self._clear_overrides(None)
        windows_snap = list(self._last_windows)

        def task():
            return audio_backend.apply_saved_routes(windows=windows_snap)

        def done(res):
            moved = len(res.get("moved") or ())
            errs = res.get("errors") or ()
            if errs:
                self._feedback(errs[0].get("error", str(errs[0])), True)
            elif moved:
                self._feedback(tr(
                    f"Applied saved rules: moved {moved} stream(s).",
                    f"已应用保存的规则：移动 {moved} 路音频流。",
                ))
            else:
                self._feedback(tr(
                    "All matching streams are already on their saved devices (or targets are offline).",
                    "所有匹配音频流已在目标设备上，或目标设备当前离线。",
                ))
            self._trigger_refresh()

        self.panel.work(task, done, lambda err: self._feedback(str(err), True), commit=True)

    def add_row(self, key, stream):
        is_output = stream["kind"] == "sink-input"
        container = self.output_rows if is_output else self.input_rows
        widget = pack(container, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        style(widget, "audio-stream-row")

        # Line 1: icon + app name + badges + remember toggle
        top = pack(widget, Gtk.Box(spacing=6))
        top.set_valign(Gtk.Align.CENTER)
        icon_img = pack(top, _resolve_stream_icon(stream.get("icon_name", ""), stream["kind"]))
        title = pack(top, text(stream["name"], "control-label"))
        title.set_ellipsize(Pango.EllipsizeMode.END)
        title.set_max_width_chars(28)
        fg_badge = pack(top, status_badge(tr("Foreground", "前台"), "info"))
        fg_badge.set_no_show_all(True)
        corked_badge = pack(top, status_badge(tr("Paused", "已暂停"), ""))
        corked_badge.set_no_show_all(True)
        spacer = Gtk.Box()
        pack(top, spacer, True)
        pin = style(Gtk.ToggleButton(label=tr("Remember", "记住")), "small-button")
        pin.set_tooltip_text(
            tr("Save this device preference for the application", "为此应用记住当前所选设备规则")
        )
        pack(top, pin)

        subtitle = pack(widget, text("", "hint"))
        subtitle.set_ellipsize(Pango.EllipsizeMode.END)
        subtitle.set_max_width_chars(48)

        # Line 2: device routing selector
        route_row = pack(widget, Gtk.Box(spacing=8))
        route_row.set_valign(Gtk.Align.CENTER)
        route_lbl = text(tr("Output", "输出") if is_output else tr("Input", "输入"), "hint")
        route_lbl.set_valign(Gtk.Align.CENTER)
        pack(route_row, route_lbl)
        device_combo = pack(route_row, self._make_combo(max_chars=28), True)

        # Line 3: volume slider + readout + mute toggle
        controls = pack(widget, Gtk.Box(spacing=8))
        scale = pack(controls, Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, 0, 100, 1), True)
        scale.set_draw_value(False)
        value = pack(controls, text("", "value"))
        mute = pack(controls, Gtk.ToggleButton(label=tr("Mute", "静音")))

        row = dict(
            widget=widget,
            icon=icon_img,
            title=title,
            subtitle=subtitle,
            fg_badge=fg_badge,
            corked_badge=corked_badge,
            device_combo=device_combo,
            pin=pin,
            scale=scale,
            value=value,
            mute=mute,
            stream=dict(stream),
            busy=False,
            updating=False,
            dragging=False,
            pending={},
        )
        scale.connect("value-changed", lambda *_: self.change(key, volume=round(scale.get_value())))
        scale.connect("button-press-event", lambda *_: row.update(dragging=True) or False)
        scale.connect("button-release-event", lambda *_: row.update(dragging=False) or False)
        scale.connect("focus-out-event", lambda *_: row.update(dragging=False) or False)
        mute.connect("toggled", lambda *_: self.change(key, muted=mute.get_active()))
        device_combo.connect("changed", lambda *_: self._on_stream_device_changed(key))
        pin.connect("toggled", lambda *_: self._on_stream_pin_toggled(key))
        self._protect_scroll(widget)
        return row

    def _on_stream_device_changed(self, key: tuple) -> None:
        row = self.entries.get(key)
        if row is None or row["updating"] or row["busy"]:
            return
        stream = dict(row["stream"])
        is_output = stream["kind"] == "sink-input"
        selected = row["device_combo"].get_active_id() or ""
        pinned = row["pin"].get_active()
        app_key = self._stream_app_key(stream)
        matched_rule = audio_backend.find_matching_route(stream, self._last_rules)
        effective_key = matched_rule[0] if matched_rule is not None else app_key
        aliases = self._stream_rule_aliases(stream)
        row["busy"] = True
        row["device_combo"].set_sensitive(False)

        if pinned and effective_key:
            self._clear_overrides(effective_key)
        else:
            self._mark_override(key)

        def task():
            if is_output:
                moved_to = audio_backend.move_sink_input(stream["index"], selected or None, stream=stream)
            else:
                moved_to = audio_backend.move_source_output(stream["index"], selected or None, stream=stream)
            if pinned and effective_key:
                kw = {"output_sink": selected} if is_output else {"input_source": selected}
                audio_backend.save_app_route(
                    effective_key, label=stream.get("name") or effective_key, aliases=aliases, **kw
                )
            return moved_to

        def finish(error=None):
            row["busy"] = False
            if widget_alive(row["device_combo"]):
                row["device_combo"].set_sensitive(True)
            if error:
                self._feedback(str(error), True)
            self._trigger_refresh()

        self.panel.work(task, lambda _: finish(), finish, commit=True)

    def _on_stream_pin_toggled(self, key: tuple) -> None:
        row = self.entries.get(key)
        if row is None or row["updating"] or row["busy"]:
            return
        stream = dict(row["stream"])
        is_output = stream["kind"] == "sink-input"
        app_key = self._stream_app_key(stream)
        if not app_key:
            return
        matched_rule = audio_backend.find_matching_route(stream, self._last_rules)
        effective_key = matched_rule[0] if matched_rule is not None else app_key
        aliases = self._stream_rule_aliases(stream)
        want_pin = row["pin"].get_active()
        default_dev = self._last_default_sink if is_output else self._last_default_source
        chosen_dev = row["device_combo"].get_active_id() or str(stream.get("device_name") or "") or default_dev
        if want_pin and not chosen_dev:
            row["updating"] = True
            row["pin"].set_active(False)
            row["updating"] = False
            self._feedback(tr("No device available to pin for this stream.", "当前没有可记住的目标设备。"))
            return

        row["busy"] = True
        self._clear_overrides(effective_key)

        def task():
            value = chosen_dev if want_pin else ""
            kw = {"output_sink": value} if is_output else {"input_source": value}
            return audio_backend.save_app_route(
                effective_key, label=stream.get("name") or effective_key, aliases=aliases, **kw
            )

        def finish(error=None):
            row["busy"] = False
            if error:
                self._feedback(str(error), True)
            else:
                name = stream.get("name") or effective_key
                if want_pin:
                    self._feedback(tr(f"Pinned device rule for {name}.", f"已记住 {name} 的设备偏好。"))
                else:
                    self._feedback(tr(f"Unpinned device rule for {name}.", f"已取消 {name} 的设备偏好。"))
            self._trigger_refresh()

        self.panel.work(task, lambda _: finish(), finish, commit=True)

    def change(self, key, **values):
        row = self.entries.get(key)
        if row is None or row["updating"]:
            return
        row["pending"].update(values)
        if "volume" in values:
            row["value"].set_text(f"{values['volume']}%")
        self.cancel_timer(row)

        def dispatch():
            source = row.pop("timer", None)
            pending = getattr(self.panel, "pending", None)
            if pending is not None:
                pending.discard(source)
            self.flush(key)
            return GLib.SOURCE_REMOVE

        source = GLib.timeout_add(100 if "volume" in values else 1, dispatch)
        row["timer"] = source
        pending = getattr(self.panel, "pending", None)
        if pending is not None:
            pending.add(source)

    def flush(self, key):
        row = self.entries.get(key)
        if row is None or row["busy"] or not row["pending"]:
            return
        values, row["pending"] = row["pending"], {}
        stream = dict(row["stream"])
        row["busy"] = True

        def finish(error=None):
            row["busy"] = False
            if error:
                row["pending"].clear()
                self._feedback(str(error), True)
            if self.entries.get(key) is row:
                self.flush(key)
            self._trigger_refresh()

        self.panel.work(lambda: audio_backend.set_stream_audio(stream, **values), lambda _: finish(), finish, commit=True)
