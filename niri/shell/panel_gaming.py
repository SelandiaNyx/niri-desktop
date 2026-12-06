"""Gaming & Compatibility Layer page (official-docs compliant, least-change architecture).

Design principle:
- Per-game settings (Proton version, PROTON_ENABLE_WAYLAND, PROTON_USE_NTSYNC, DXVK,
  Gamescope resolution/HDR/upscaling, per-game MangoHud toggle, FPS limit & VSync) stay
  inside Steam or Lutris so global config never conflicts with individual games.
- Control Center configures ONLY desktop/compositor/daemon layers that Steam & Lutris cannot:
  1. Display-only MangoHud visual template (~/.config/MangoHud/MangoHud.conf)
  2. GameMode daemon policy (~/.config/gamemode.ini via DiffSheet)
  3. Read-only compatibility runtime diagnostics & global-env conflict cleanup
  4. Niri compositor game window rules (conf/window-rules-games.kdl via DiffSheet)
  5. Waydroid Android container host integration (waydroid prop & clipboard stack)
"""
from __future__ import annotations

import grp
import os
import pwd

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk

from _panel_runtime import (
    AsyncGate,
    clear_container,
    copy_to_clipboard,
    set_widgets_sensitive,
    widget_alive,
)
import capability_registry
import config_files_backend as cfg_backend
import config_structured
from control_widgets import card_grid, data_row, grid_add, pack, setting_row, status_badge, style, wrap_label
import gaming_backend
from i18n import tr
from omni_ui import (
    SubtabBar,
    bento_card,
    omni_action_grid,
    omni_combo,
    omni_segmented,
    omni_switch,
)
import panel_configs


def probe_gamemode_group(*, group_name: str = "gamemode") -> dict:
    """Check whether the current user belongs to the ``gamemode`` group for renice/ioprio."""
    uid = os.getuid()
    try:
        pw = pwd.getpwuid(uid)
        user = pw.pw_name
        primary_gid = pw.pw_gid
    except KeyError:
        user = os.environ.get("USER", str(uid))
        primary_gid = os.getgid()
    try:
        gr = grp.getgrnam(group_name)
    except KeyError:
        return {"group_exists": False, "in_group": False, "active_in_session": False, "user": user}
    in_db = user in gr.gr_mem or primary_gid == gr.gr_gid
    active = gr.gr_gid in os.getgroups() or primary_gid == gr.gr_gid
    return {
        "group_exists": True,
        "in_group": in_db or active,
        "active_in_session": active,
        "user": user,
    }


class GamingPage(Gtk.Box):
    SUBTABS = (
        ("overlay", "HUD & GameMode", "叠层与调度守护"),
        ("proton", "Compatibility & Rules", "兼容层与窗口规则"),
        ("waydroid", "Waydroid", "Waydroid 安卓容器"),
    )

    def __init__(self, panel, *, installed_pkgs: set[str] | None = None):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self.panel = panel
        self._installed_pkgs = installed_pkgs
        self.controls: dict[str, object] = {}
        self._gm_orig_text = ""
        self._games_kdl_text = ""
        self._gate = AsyncGate()
        self._diag_gate = AsyncGate()
        self.connect("destroy", lambda *_: self.suspend())
        wide = getattr(panel, "panel_width", 1200) >= 1020

        self.dep_strip = None
        self.subtabs = SubtabBar(self.SUBTABS, lambda k: self.stack.set_visible_child_name(k))
        pack(self, self.subtabs)

        self.stack = Gtk.Stack()
        self.stack.set_hhomogeneous(False)
        self.stack.set_vhomogeneous(False)
        self.stack.set_transition_type(Gtk.StackTransitionType.CROSSFADE)
        self.stack.set_transition_duration(120)
        pack(self, self.stack, True)

        self._wide = wide
        self._populate_tabs()

    def _populate_tabs(self):
        for child in self.stack.get_children():
            child.destroy()
        self.controls.clear()
        self.stack.add_named(self._build_overlay(self._wide), "overlay")
        self.stack.add_named(self._build_proton(self._wide), "proton")
        self.stack.add_named(self._build_waydroid(self._wide), "waydroid")
        self.stack.show_all()
        self.stack.set_visible_child_name(self.subtabs.current or "overlay")

    def rebuild_tabs(self):
        self._installed_pkgs = None
        self._populate_tabs()

    def suspend(self):
        self._gate.invalidate()
        self._diag_gate.invalidate()

    def _copy_text(self, text: str, label: str):
        copy_to_clipboard(self.panel, text, tr("Copied: ", "已复制：") + label)

    def _build_overlay(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))
        pkgs = self._installed_pkgs

        # Card 1: Display-only MangoHud visual template (zero fps_limit/vsync/global MANGOHUD override)
        hud = bento_card(
            tr("MANGOHUD DISPLAY TEMPLATE", "MangoHud 叠层外观模板"),
            tr("Sets layout and corner in ~/.config/MangoHud/MangoHud.conf only; enable MangoHud, FPS cap & VSync per game in Steam or Lutris",
               "仅写入 ~/.config/MangoHud/MangoHud.conf 的显示样式与角落位置；是否启用、限帧与垂直同步请在 Steam / Lutris 单游戏内设置"),
            icon_name="input-gaming-symbolic",
            live=True,
            requires=("mangohud",),
            installed_pkgs=pkgs,
            panel=self.panel,
        )
        r_pre, pre_btns = omni_segmented(
            self.panel, "gaming.mangohud_preset",
            tr("Overlay layout preset", "叠层显示预设"),
            [
                ("fps", tr("FPS Only", "仅帧率")),
                ("compact", tr("Compact", "精简横条")),
                ("full", tr("Full Metrics", "完整指标")),
            ],
            installed_pkgs=pkgs,
        )
        pack(hud, r_pre)
        self.controls["gaming.mangohud_preset"] = pre_btns

        r_pos, pos_cb = omni_combo(
            self.panel, "gaming.mangohud_position",
            tr("Overlay corner", "叠层显示位置"),
            [
                ("top-left", tr("Top Left", "左上角")),
                ("top-right", tr("Top Right", "右上角")),
                ("bottom-left", tr("Bottom Left", "左下角")),
                ("bottom-right", tr("Bottom Right", "右下角")),
            ],
            installed_pkgs=pkgs,
        )
        pack(hud, r_pos)
        self.controls["gaming.mangohud_position"] = pos_cb

        pack(hud, wrap_label(
            tr("Never writes global MANGOHUD=1, fps_limit, or vsync — zero interference with DXVK, Gamescope, or VRR.",
               "绝不写入全局 MANGOHUD=1、fps_limit 或 vsync，避免干扰游戏内限帧、DXVK、Gamescope 与 VRR。"),
            "hint",
        ))
        grid_add(grid, hud)

        # Card 2: Official per-game launch option reference (copy-only, zero global writes)
        tpl_card = bento_card(
            tr("PER-GAME LAUNCH TEMPLATES (COPY ONLY)", "官方单游戏启动参数参考（仅复制，不写全局）"),
            tr("Configure Proton, Gamescope, HDR & Wayland per game inside Steam Properties or Lutris Configure",
               "Proton 版本、Gamescope、HDR 与 Wayland 驱动应按游戏在 Steam 属性或 Lutris 配置中单独设置"),
            icon_name="utilities-terminal-symbolic",
            live=True,
            panel=self.panel,
        )
        for item in gaming_backend.OFFICIAL_LAUNCH_TEMPLATES:
            row_box = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=3), "dep-row")
            head = Gtk.Box(spacing=6)
            pack(head, wrap_label(tr(item["title_en"], item["title_zh"]), "control-label"), True)
            copy_btn = style(Gtk.Button(label=tr("Copy", "复制")), "small-button")
            copy_btn.connect("clicked", lambda _b, c=item["cmd"]: self._copy_text(c, c))
            pack(head, copy_btn)
            pack(row_box, head)
            cmd_lbl = pack(row_box, wrap_label(item["cmd"], "dep-pkg-name"))
            cmd_lbl.set_selectable(True)
            pack(row_box, wrap_label(tr(item["note_en"], item["note_zh"]), "hint"))
            pack(tpl_card, row_box)
        grid_add(grid, tpl_card)

        # Card 3: Structured GameMode daemon policy editor (~/.config/gamemode.ini)
        gm_card = bento_card(
            tr("GAMEMODE DAEMON POLICY (~/.config/gamemode.ini)", "GameMode 守护策略（~/.config/gamemode.ini）"),
            tr("Configures gamemoded CPU/I/O priority and governors when a game opts in via gamemoderun",
               "配置 gamemoded 的进程/I/O 优先级与调频策略，仅在游戏通过 gamemoderun 主动接入时生效"),
            icon_name="preferences-system-symbolic",
            live=True,
            requires=("gamemode",),
            installed_pkgs=pkgs,
            panel=self.panel,
            config_id="desk.gamemode",
        )
        self.gm_renice = Gtk.SpinButton.new_with_range(0, 20, 1)
        self.gm_renice.set_value(10)
        pack(gm_card, setting_row(
            tr("CPU renice (0–20, negated to nice -N)", "CPU 优先级（0–20，正数 N 生效为负 nice 值）"),
            self.gm_renice,
            tr("Per gamemoded(8), renice=10 applies nice -10 and requires gamemode group membership",
               "按 gamemoded(8) 规范，设为 10 即 nice 负值 -10，需加入 gamemode 组生效"),
        ))

        self.gm_ioprio = Gtk.SpinButton.new_with_range(0, 7, 1)
        self.gm_ioprio.set_value(0)
        pack(gm_card, setting_row(tr("I/O priority (0 = highest)", "I/O 优先级（0 最高）"), self.gm_ioprio))

        self.gm_softrealtime = Gtk.ComboBoxText()
        for opt in ("off", "auto", "on"):
            self.gm_softrealtime.append(opt, opt)
        self.gm_softrealtime.set_active_id("off")
        pack(gm_card, setting_row(tr("Soft realtime (softrealtime)", "软实时调度策略"), self.gm_softrealtime))

        self.gm_desiredgov = Gtk.ComboBoxText()
        self.gm_defaultgov = Gtk.ComboBoxText()
        pack(gm_card, setting_row(tr("Game governor (desiredgov)", "游戏调频器（desiredgov）"), self.gm_desiredgov))
        pack(gm_card, setting_row(tr("Default governor (defaultgov)", "默认调频器（defaultgov）"), self.gm_defaultgov))

        pack(gm_card, wrap_label(
            tr(
                "PPD guidance: on Intel HWP (intel_pstate) or power-profiles-daemon systems, keep desiredgov and defaultgov set to powersave when [custom] hooks delegate EPP switching to PPD to prevent governor conflicts.",
                "PPD 协同说明：在 Intel（intel_pstate）与 power-profiles-daemon 环境下，若由 [custom] 钩子联动切换 EPP，请保持 desiredgov 与 defaultgov 均为 powersave，避免与 PPD 互相覆盖调频策略。",
            ),
            "hint",
        ))

        self.gm_hooks_box = pack(gm_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4))
        gm_save_btn = style(Gtk.Button(label=tr("Review Diff & Save gamemode.ini", "对比差异并保存配置")), "accent-button")
        gm_save_btn.get_style_context().add_class("small-button")
        gm_save_btn.connect("clicked", lambda _: self._save_gamemode_structured())
        pack(gm_card, gm_save_btn)
        grid_add(grid, gm_card, full_width=True)
        self._load_gamemode_structured()
        return page

    def _populate_gamemode_governors(
        self,
        extra_selected: tuple[str, ...] = (),
        *,
        avail: list[str] | None = None,
    ) -> list[str]:
        govs = list(config_structured.available_cpu_governors() if avail is None else avail)
        if not govs:
            govs = ["powersave"]
        for combo in (self.gm_desiredgov, self.gm_defaultgov):
            combo.remove_all()
            for gov in govs:
                combo.append(gov, gov)
            for item in extra_selected:
                if item and item not in govs:
                    combo.append(item, f"{item} ({tr('unavailable', '本机不可用')})")
        default_pick = "powersave" if "powersave" in govs else govs[0]
        self.gm_desiredgov.set_active_id(default_pick)
        self.gm_defaultgov.set_active_id(default_pick)
        return govs

    @staticmethod
    def _read_gamemode_data() -> dict:
        raw = cfg_backend.read_config("desk.gamemode").get("content", "")
        parsed = config_structured.gamemode_parse(raw)
        avail = list(config_structured.available_cpu_governors() or ())
        grp_info = probe_gamemode_group()
        return {"raw": raw, "parsed": parsed, "avail": avail, "grp_info": grp_info}

    def _render_gamemode_data(self, payload: dict):
        raw = str(payload.get("raw") or "")
        parsed = payload.get("parsed") or {}
        avail = payload.get("avail")
        grp_info = payload.get("grp_info") or probe_gamemode_group()
        self._gm_orig_text = raw
        desired = str(parsed.get("desiredgov") or "powersave")
        default = str(parsed.get("defaultgov") or "powersave")
        self._populate_gamemode_governors((desired, default), avail=avail)
        self.gm_renice.set_value(int(parsed.get("renice", 10)))
        self.gm_ioprio.set_value(int(parsed.get("ioprio", 0)))
        self.gm_softrealtime.set_active_id(str(parsed.get("softrealtime") or "off"))
        self.gm_desiredgov.set_active_id(desired)
        self.gm_defaultgov.set_active_id(default)
        clear_container(self.gm_hooks_box)

        if grp_info.get("active_in_session"):
            grp_badge = status_badge(tr("In gamemode group", "已加入 gamemode 组"), "ok")
        elif grp_info.get("in_group"):
            grp_badge = status_badge(tr("In group (re-login to activate)", "已加入（重新登录生效）"), "warn")
        else:
            grp_badge = status_badge(tr("Not in gamemode group", "未加入 gamemode 组"), "warn")
        pack(self.gm_hooks_box, data_row(
            wrap_label(tr("User gamemode group membership", "当前用户 gamemode 组权限"), "control-label"),
            grp_badge,
        ))
        if not grp_info.get("in_group"):
            add_cmd = f"sudo usermod -aG gamemode {grp_info.get('user', '')}"
            pack(self.gm_hooks_box, wrap_label(
                tr("Add your user to enable renice/ioprio: {cmd} (then re-login).",
                   "加入该组后方可启用 renice 与 ioprio：{cmd}（执行后重新登录）。").format(cmd=add_cmd),
                "hint",
            ))

        managed = bool(parsed.get("custom_managed_by_selandia", False))
        badge = status_badge(
            tr("Managed by Selandia", "由 Selandia 托管") if managed else tr("Custom hooks", "自定义钩子"),
            "ok" if managed else "info",
        )
        pack(self.gm_hooks_box, data_row(
            wrap_label(tr("[custom] start / end hooks (read-only)", "[custom] 启停联动钩子（只读）"), "control-label"),
            badge,
        ))
        if parsed.get("custom_start"):
            pack(self.gm_hooks_box, wrap_label(f"start={parsed['custom_start']}", "hint"))
        if parsed.get("custom_end"):
            pack(self.gm_hooks_box, wrap_label(f"end={parsed['custom_end']}", "hint"))
        self.gm_hooks_box.show_all()

    def _load_gamemode_structured(self):
        self._render_gamemode_data(self._read_gamemode_data())

    def _save_gamemode_structured(self):
        data = {
            "renice": self.gm_renice.get_value_as_int(),
            "ioprio": self.gm_ioprio.get_value_as_int(),
            "softrealtime": self.gm_softrealtime.get_active_id() or "off",
            "desiredgov": self.gm_desiredgov.get_active_id() or "powersave",
            "defaultgov": self.gm_defaultgov.get_active_id() or "powersave",
        }
        rendered = config_structured.gamemode_render(data, orig_text=self._gm_orig_text)
        panel_configs.open_config(self.panel, "desk.gamemode", show_diff=True, proposed_text=rendered)

    def _build_proton(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))
        pkgs = self._installed_pkgs

        # Card 1: Read-only Compatibility & Host Runtime Readiness Diagnostics
        diag_card = bento_card(
            tr("COMPATIBILITY RUNTIME DIAGNOSTICS (READ-ONLY)", "兼容层与系统运行栈检测（只读）"),
            tr("Verifies kernel NTSync, Vulkan multilib, Gamescope WSI, and zero conflicting global env overrides",
               "检测内核 NTSync、32/64 位 Vulkan 驱动、Gamescope 合成图层及是否存在冲突的全局环境变量"),
            icon_name="security-high-symbolic",
            live=True,
            panel=self.panel,
        )
        self.diag_rows = pack(diag_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        diag_btns = pack(diag_card, Gtk.Box(spacing=8))
        self.diag_ref_btn = style(Gtk.Button(label=tr("Refresh", "重新检测")), "small-button")
        self.diag_ref_btn.connect("clicked", lambda _: self._refresh_diagnostics_async())
        pack(diag_btns, self.diag_ref_btn)
        self.clean_global_btn = style(Gtk.Button(label=tr("Clean legacy global overrides", "清理旧版全局覆盖项")), "small-button")
        self.clean_global_btn.connect("clicked", lambda _: self._clean_legacy_globals())
        pack(diag_btns, self.clean_global_btn)
        grid_add(grid, diag_card)

        # Card 2: Game Launchers & Compatibility Managers
        launchers = bento_card(
            tr("GAME PLATFORMS & RUNNER MANAGERS", "游戏平台与兼容层管理工具"),
            tr("Configure Proton/Wine versions and per-game launch options directly inside Steam, Lutris, or ProtonPlus",
               "直接在 Steam、Lutris 或 ProtonPlus 内管理各游戏的兼容层版本与启动参数，互不干扰"),
            icon_name="applications-games-symbolic", live=True, panel=self.panel,
        )
        for name, pkg, cmd in (("Steam", "steam", "steam"), ("Lutris", "lutris", "lutris"), ("ProtonPlus", "protonplus", "protonplus")):
            found = capability_registry.is_pkg_installed(pkg, installed_pkgs=pkgs)
            act = style(Gtk.Button(label=tr("Launch", "启动")), "small-button")
            act.set_sensitive(found)
            act.connect("clicked", lambda _b, c=cmd, ok=found: self.panel.launch_external([c]) if ok else None)
            pack(launchers, data_row(
                wrap_label(name, "control-label"),
                status_badge(tr("Installed", "已安装") if found else tr("Missing", "未安装"), "ok" if found else "warn"),
                act,
            ))
        grid_add(grid, launchers)

        # Card 3: Structured Niri window-rules-games.kdl editor
        rules_card = bento_card(
            tr("NIRI GAME WINDOW RULES (conf/window-rules-games.kdl)", "Niri 游戏窗口规则（window-rules-games.kdl）"),
            tr("Compositor-level per-game fullscreen, floating, and VRR rules (with diff review and niri validate)",
               "合成器级逐游戏全屏、浮动与 VRR 规则（Steam/Lutris 无法替代，保存前自动校验并热重载）"),
            icon_name="focus-windows-symbolic",
            live=True,
            requires=("niri",),
            installed_pkgs=pkgs,
            panel=self.panel,
            config_id="niri.games",
        )
        self.game_rules_list = pack(rules_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))

        add_box = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6), "dep-row")
        pack(add_box, wrap_label(tr("Add game window rule", "新增游戏窗口规则"), "control-label"))
        form_row = pack(add_box, Gtk.Box(spacing=6))
        self.rule_app_entry = pack(form_row, Gtk.Entry(), True)
        self.rule_app_entry.set_placeholder_text(tr("app-id regex (e.g. ^steam_app_123$)", "app-id 正则（如 ^steam_app_123$）"))
        self.rule_title_entry = pack(form_row, Gtk.Entry(), True)
        self.rule_title_entry.set_placeholder_text(tr("title regex (optional)", "窗口标题正则（可选）"))

        opts_row = pack(add_box, Gtk.Box(spacing=10))
        self.rule_fs_chk = Gtk.CheckButton.new_with_label(tr("Fullscreen", "自动全屏"))
        self.rule_fs_chk.set_active(True)
        pack(opts_row, self.rule_fs_chk)
        self.rule_vrr_chk = Gtk.CheckButton.new_with_label(tr("Enable VRR", "启用 VRR"))
        self.rule_vrr_chk.set_active(True)
        pack(opts_row, self.rule_vrr_chk)
        add_btn = style(Gtk.Button(label=tr("Review Diff & Add Rule", "对比差异并添加")), "accent-button")
        add_btn.get_style_context().add_class("small-button")
        add_btn.connect("clicked", lambda _: self._add_game_rule())
        pack(opts_row, add_btn)
        pack(rules_card, add_box)
        grid_add(grid, rules_card, full_width=True)

        self._load_runtime_diagnostics()
        self._load_game_rules()
        return page

    def _render_runtime_diagnostics(self, diag: dict):
        clear_container(self.diag_rows)
        hyg = diag.get("hygiene") or {}
        clean = bool(hyg.get("clean", True))
        stale_n = len(hyg.get("stale_files") or ()) + len(hyg.get("polluted_vars") or ()) + int(bool(hyg.get("mangohud_timing_override")))
        ntsync = bool(diag.get("ntsync_ready"))
        vk_icds = bool(diag.get("vulkan_icds"))
        lib32_vk = bool(diag.get("lib32_vulkan"))
        gs_ready = bool(diag.get("gamescope_ready"))
        gs_wsi = bool(diag.get("gamescope_wsi"))
        gm_ready = bool(diag.get("gamemode_ready"))
        lib32_gm = bool(diag.get("lib32_gamemode"))
        mangoapp = bool(diag.get("mangoapp_ready"))
        rows = (
            (
                tr("Kernel NTSync (/dev/ntsync)", "内核 NTSync（/dev/ntsync）"),
                (tr("Ready", "就绪") + f" · {diag.get('kernel_release', '')}") if ntsync else tr("Unavailable", "不可用"),
                "ok" if ntsync else "warn",
            ),
            (
                tr("Vulkan ICD & 32-bit Multilib", "Vulkan 驱动与 32 位 Multilib"),
                tr("64 + 32-bit ready", "64/32 位齐全") if (vk_icds and lib32_vk) else (
                    tr("64-bit only", "仅 64 位") if vk_icds else tr("Missing", "缺失")
                ),
                "ok" if (vk_icds and lib32_vk) else "warn",
            ),
            (
                tr("Gamescope & WSI Layer", "Gamescope 与 WSI 图层"),
                tr("Ready", "就绪") if (gs_ready and gs_wsi) else tr("Not installed", "未安装"),
                "ok" if (gs_ready and gs_wsi) else "info",
            ),
            (
                tr("GameMode (64/32-bit) & MangoApp", "GameMode 与 MangoApp"),
                " · ".join([
                    "GameMode" if gm_ready else "No GameMode",
                    "lib32" if lib32_gm else "no-lib32",
                    "mangoapp" if mangoapp else "no-mangoapp",
                ]),
                "ok" if (gm_ready and lib32_gm) else "info",
            ),
            (
                tr("Global Session Isolation", "全局会话环境洁净度"),
                tr("Clean (no conflicting global overrides)", "洁净（无冲突全局覆盖）") if clean else tr(
                    f"Legacy overrides found ({stale_n})",
                    f"检测到旧版全局覆盖（{stale_n} 项）",
                ),
                "ok" if clean else "warn",
            ),
        )
        for title, badge_txt, kind in rows:
            pack(self.diag_rows, data_row(wrap_label(title, "control-label"), status_badge(badge_txt, kind)))
        self.clean_global_btn.set_sensitive(not clean)
        self.diag_rows.show_all()

    def _load_runtime_diagnostics(self):
        diag = gaming_backend.read_runtime_diagnostics(installed_pkgs=self._installed_pkgs)
        self._render_runtime_diagnostics(diag if isinstance(diag, dict) else {})

    def _refresh_diagnostics_async(self):
        token = self._diag_gate.next()
        pkgs = self._installed_pkgs
        ref_btn = getattr(self, "diag_ref_btn", None)
        set_widgets_sensitive((ref_btn,), False)

        def _done(diag):
            if not self._diag_gate.is_current(token) or not widget_alive(self, self.panel):
                return
            set_widgets_sensitive((ref_btn,), True)
            self._render_runtime_diagnostics(diag if isinstance(diag, dict) else {})

        def _failed(err):
            if not self._diag_gate.is_current(token) or not widget_alive(self, self.panel):
                return
            set_widgets_sensitive((ref_btn,), True)
            self.panel.feedback(str(err), True)

        self.panel.work(lambda: gaming_backend.read_runtime_diagnostics(installed_pkgs=pkgs), _done, _failed)

    def _clean_legacy_globals(self):
        set_widgets_sensitive((self.clean_global_btn,), False)
        pkgs = self._installed_pkgs

        def op():
            res = gaming_backend.clean_legacy_global_overrides()
            diag = gaming_backend.read_runtime_diagnostics(installed_pkgs=pkgs)
            return res, diag

        def done(payload):
            if isinstance(payload, tuple) and len(payload) == 2:
                res, diag = payload
            else:
                res, diag = payload, None
            n = (
                len(res.get("removed_files") or ())
                + len(res.get("unset_vars") or ())
                + int(bool(res.get("stripped_mangohud_timing")))
            )
            self.panel.feedback(
                tr(f"Cleaned {n} legacy global gaming override(s)", f"已清理 {n} 项旧版全局游戏覆盖配置")
                if n else tr("Global environment is already clean", "全局游戏环境已保持洁净")
            )
            if isinstance(diag, dict):
                self._render_runtime_diagnostics(diag)
            else:
                self._refresh_diagnostics_async()

        def failed(err):
            set_widgets_sensitive((self.clean_global_btn,), True)
            self.panel.feedback(str(err), True)

        self.panel.work(op, done, failed, commit=True)

    @staticmethod
    def _read_game_rules_data() -> tuple[str, list[dict]]:
        raw = cfg_backend.read_config("niri.games").get("content", "")
        return raw, config_structured.games_rules_parse(raw)

    def _render_game_rules(self, raw: str, rules: list[dict]):
        self._games_kdl_text = raw
        clear_container(self.game_rules_list)
        for rule in rules:
            idx = rule["index"]
            match_desc = " | ".join(
                " ".join(f"{k}={v}" for k, v in m.items()) for m in (rule.get("matches") or [])
            ) or tr("Unconditional rule", "通用规则")
            title_txt = rule.get("comment") or f"Rule #{idx + 1}"
            left = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
            pack(left, wrap_label(f"#{idx + 1} · {title_txt}", "control-label"))
            pack(left, wrap_label(match_desc, "hint"))

            chips = Gtk.Box(spacing=4)
            if rule.get("open_fullscreen"):
                pack(chips, status_badge(tr("FS", "全屏"), "info"))
            if rule.get("open_floating"):
                pack(chips, status_badge(tr("FLOAT", "浮动"), "warn"))
            vrr_on = bool(rule.get("variable_refresh_rate"))
            vrr_sw = Gtk.Switch()
            vrr_sw.set_active(vrr_on)
            vrr_sw.set_state(vrr_on)
            vrr_sw.set_valign(Gtk.Align.CENTER)
            vrr_sw.set_tooltip_text(tr("Toggle variable-refresh-rate for this rule", "切换该规则的 VRR 开关"))
            vrr_sw.connect("state-set", lambda _w, flag, i=idx: (self._toggle_rule_vrr(i, bool(flag)), True)[1])
            pack(chips, wrap_label("VRR", "hint"))
            pack(chips, vrr_sw)
            pack(self.game_rules_list, data_row(left, chips))
        self.game_rules_list.show_all()

    def _load_game_rules(self):
        raw, rules = self._read_game_rules_data()
        self._render_game_rules(raw, rules)

    def _toggle_rule_vrr(self, rule_index: int, enabled: bool):
        try:
            rendered = config_structured.games_rules_set_vrr(self._games_kdl_text, rule_index, enabled)
            panel_configs.open_config(self.panel, "niri.games", show_diff=True, proposed_text=rendered)
        except (ValueError, IndexError, KeyError, OSError, RuntimeError, TypeError) as err:
            self.panel.feedback(str(err), True)

    def _add_game_rule(self):
        app_id = self.rule_app_entry.get_text().strip()
        title = self.rule_title_entry.get_text().strip()
        if not app_id and not title:
            self.panel.feedback(tr("Enter an app-id or title regex first", "请先填写 app-id 或窗口标题正则"), True)
            return
        try:
            rendered = config_structured.games_rules_add_rule(
                self._games_kdl_text,
                app_id=app_id,
                title=title,
                open_fullscreen=self.rule_fs_chk.get_active(),
                variable_refresh_rate=self.rule_vrr_chk.get_active(),
            )
            panel_configs.open_config(self.panel, "niri.games", show_diff=True, proposed_text=rendered)
        except (ValueError, IndexError, KeyError, OSError, RuntimeError, TypeError) as err:
            self.panel.feedback(str(err), True)

    def _build_waydroid(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))
        pkgs = self._installed_pkgs

        wd = bento_card(
            tr("WAYDROID CONTAINER", "Waydroid 安卓容器"),
            tr("Configures Waydroid host multi-window property, clipboard sync check, and session controls",
               "配置 Waydroid 宿主机多窗口属性、剪贴板同步状态与容器会话启停"),
            icon_name="phone-symbolic",
            live=True,
            requires=("waydroid",),
            installed_pkgs=pkgs,
            panel=self.panel,
        )
        r_mw, sw_mw = omni_switch(self.panel, "gaming.waydroid_multiwindow",
                                  tr("Multi-window mode (persist.waydroid.multi_windows)", "多窗口模式（persist.waydroid.multi_windows）"),
                                  installed_pkgs=pkgs)
        pack(wd, r_mw)
        self.controls["gaming.waydroid_multiwindow"] = sw_mw
        r_cb, sw_cb = omni_switch(self.panel, "gaming.waydroid_clipboard",
                                  tr("Clipboard sync (python-pyclip + wl-clipboard)", "与容器共享剪贴板（需 python-pyclip）"),
                                  installed_pkgs=pkgs)
        pack(wd, r_cb)
        self.controls["gaming.waydroid_clipboard"] = sw_cb
        pack(wd, omni_action_grid([
            (tr("Start Waydroid UI", "启动 Waydroid 界面"), "media-playback-start-symbolic",
             lambda: self.panel.launch_external(["waydroid", "show-full-ui"]), ("waydroid",)),
            (tr("Stop Waydroid session", "停止 Waydroid 会话"), "media-playback-stop-symbolic",
             lambda: self.panel.launch_external(["waydroid", "session", "stop"]), ("waydroid",)),
        ], installed_pkgs=pkgs))
        grid_add(grid, wd, full_width=True)
        return page

    def select_subtab(self, key: str | None):
        if key:
            self.subtabs.select(key, notify=True)

    def cycle_subtab(self, delta: int):
        self.subtabs.cycle(delta)

    def refresh(self):
        token = self._gate.next()
        pkgs = self._installed_pkgs

        def _read_all():
            gm = self._read_gamemode_data()
            diag = gaming_backend.read_runtime_diagnostics(installed_pkgs=pkgs)
            rules_raw, rules = self._read_game_rules_data()
            return gm, diag, rules_raw, rules

        def _done(payload):
            if not self._gate.is_current(token) or not widget_alive(self, self.panel):
                return
            gm, diag, rules_raw, rules = payload
            self._render_gamemode_data(gm)
            self._render_runtime_diagnostics(diag if isinstance(diag, dict) else {})
            self._render_game_rules(rules_raw, rules)

        def _failed(err):
            if not self._gate.is_current(token) or not widget_alive(self, self.panel):
                return
            self.panel.feedback(str(err), True)

        self.panel.work(_read_all, _done, _failed)
