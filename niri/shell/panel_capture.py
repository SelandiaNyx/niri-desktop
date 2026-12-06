"""Capture, Niri Color Picker, Offline OCR, Hardware Recording & Clipboard Policy."""
from __future__ import annotations

import shlex
import shutil

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk

from control_widgets import card_grid, grid_add, pack, wrap_label
from i18n import tr
from omni_ui import (
    SubtabBar,
    bento_card,
    omni_action_grid,
    omni_combo,
    omni_entry,
    omni_segmented,
    omni_switch,
)


class CapturePage(Gtk.Box):
    SUBTABS = (
        ("screenshot", "Niri Capture, Picker & OCR", "原生截图、取色与识字"),
        ("recording", "Hardware Recording", "硬件加速录屏"),
        ("clipboard", "Clipboard Policy", "剪贴板与锁屏隐私"),
    )

    def __init__(self, panel):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self.panel = panel
        wide = getattr(panel, "panel_width", 1200) >= 1020

        # Missing packages are auto-detected inline inside each feature card.
        self.subtabs = SubtabBar(self.SUBTABS, lambda k: self.stack.set_visible_child_name(k))
        pack(self, self.subtabs)

        self.stack = Gtk.Stack()
        self.stack.set_hhomogeneous(False)
        self.stack.set_vhomogeneous(False)
        self.stack.set_transition_type(Gtk.StackTransitionType.CROSSFADE)
        self.stack.set_transition_duration(120)

        self.stack.add_named(self._build_screenshot(wide), "screenshot")
        self.stack.add_named(self._build_recording(wide), "recording")
        self.stack.add_named(self._build_clipboard(wide), "clipboard")
        pack(self, self.stack, True)

    def _build_screenshot(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))

        ss = bento_card(tr("NIRI SCREENSHOT", "Niri 原生截图"),
                        tr("Uses Niri built-in interactive capture (conf/01-startup.kdl)",
                           "使用 Niri 内置交互截图（保存路径写入 conf/01-startup.kdl）"),
                        icon_name="camera-photo-symbolic", live=True, requires=("niri",))
        pack(ss, omni_entry(self.panel, "capture.save_dir", tr("Screenshot directory", "截图保存目录"),
                            "~/Pictures/Screenshots", button_label=tr("Save", "保存"))[0])
        pack(ss, omni_action_grid([
            (tr("Interactive Region (Mod+Shift+S)", "交互选区截图（Mod+Shift+S）"), "edit-select-all-symbolic",
             lambda: self.panel.launch(["niri", "msg", "action", "screenshot"])),
            (tr("Active Window (Alt+Print)", "当前窗口截图（Alt+Print）"), "window-new-symbolic",
             lambda: self.panel.launch(["niri", "msg", "action", "screenshot-window"])),
            (tr("Full Screen (Ctrl+Print)", "全屏截图（Ctrl+Print）"), "video-display-symbolic",
             lambda: self.panel.launch(["niri", "msg", "action", "screenshot-screen"])),
            (tr("Annotate Clipboard (Satty)", "打开 Satty 标注剪贴板"), "document-edit-symbolic",
             self._annotate_clipboard, ("satty", "wl-clipboard")),
        ]))
        grid_add(grid, ss)

        tools = bento_card(tr("NATIVE COLOR PICKER & OFFLINE OCR", "原生取色器与离线屏幕识字"),
                           tr("Uses Niri pick-color (replaces hyprpicker) & local Tesseract OCR",
                              "直连 Niri 原生取色协议（替代 hyprpicker）与本地离线 Tesseract 识字"),
                           icon_name="color-select-symbolic", live=True)
        pack(tools, omni_segmented(self.panel, "capture.picker_format", tr("Color picker copy format", "取色器复制格式"), [
            ("hex", "#HEX"), ("rgb", "RGB"), ("hsl", "HSL"),
        ])[0])
        pack(tools, omni_combo(self.panel, "capture.ocr_lang", tr("Screen OCR language pack", "屏幕文字识别（OCR）语言"), [
            ("chi_sim+eng", tr("Chinese + English", "简体中文 + 英文")),
            ("eng", tr("English only", "仅英文")),
        ])[0])
        pack(tools, omni_action_grid([
            (tr("Pick Color (Mod+Shift+C)", "屏幕取色（Mod+Shift+C）"), "color-select-symbolic",
             lambda: self.panel.launch_external([self.panel.desktop_script(), "color-pick"])),
            (tr("OCR Clipboard Image", "识别剪贴板图片文字"), "accessories-character-map-symbolic",
             lambda: self.panel.launch_external([self.panel.desktop_script(), "ocr"]), ("tesseract",)),
        ]))
        grid_add(grid, tools)
        return page

    @staticmethod
    def _recorder_gui_binary() -> str | None:
        for candidate in ("gpu-screen-recorder-ui", "gpu-screen-recorder-gtk"):
            path = shutil.which(candidate)
            if path:
                return candidate
        return None

    def _annotate_clipboard(self) -> None:
        title = shlex.quote(tr("Annotate Clipboard", "剪贴板标注"))
        body = shlex.quote(tr(
            "Copy a PNG screenshot to the clipboard first (Print or Mod+Shift+S).",
            "请先截图到剪贴板（Print 或 Mod+Shift+S），再打开 Satty 标注。",
        ))
        script = (
            "set -euo pipefail; "
            "if ! wl-paste --list-types 2>/dev/null | grep -qx 'image/png'; then "
            f"  command -v notify-send >/dev/null && notify-send -a 'Selandia Capture' {title} {body}; "
            "  exit 1; "
            "fi; "
            "wl-paste --type image/png | satty --filename -"
        )
        self.panel.launch_external(["bash", "-c", script])

    def _launch_recorder_ui(self) -> None:
        binary = self._recorder_gui_binary()
        if binary:
            self.panel.launch_external([binary])
            return
        self.panel.feedback(
            tr(
                "Only the gpu-screen-recorder CLI is installed. Install AUR package "
                "gpu-screen-recorder-ui or gpu-screen-recorder-gtk for a graphical UI.",
                "官方仓库仅提供 gpu-screen-recorder 命令行核心；如需图形录屏界面，请从 AUR 安装 "
                "gpu-screen-recorder-ui 或 gpu-screen-recorder-gtk。",
            ),
            True,
        )

    def _build_recording(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        rec = bento_card(tr("HARDWARE SCREEN RECORDING (VA-API)", "VA-API 硬件录屏与即时回放"),
                         tr("Uses VA-API hardware encoding via gpu-screen-recorder for low-overhead Wayland capture",
                            "通过 gpu-screen-recorder 调用 VA-API 硬件编码器进行低开销 Wayland 录屏与回放"),
                         icon_name="media-record-symbolic", live=True, requires=("gpu-screen-recorder",))
        recorder_gui = self._recorder_gui_binary()
        hint_text = (
            tr(
                "Uses gpu-screen-recorder for VA-API hardware recording and instant replay.",
                "使用 gpu-screen-recorder 进行 VA-API 硬件录屏与即时回放。",
            )
            if recorder_gui else
            tr(
                "Arch extra/gpu-screen-recorder provides the CLI engine only. Install AUR package "
                "gpu-screen-recorder-ui or gpu-screen-recorder-gtk for a graphical recorder window.",
                "Arch 官方 extra/gpu-screen-recorder 仅含命令行核心；如需图形录屏面板，"
                "请通过 AUR 安装 gpu-screen-recorder-ui 或 gpu-screen-recorder-gtk。",
            )
        )
        pack(rec, wrap_label(hint_text, "hint"))
        action_grid = omni_action_grid([
            (tr("Open Recorder UI", "打开硬件录屏界面"), "media-record-symbolic",
             self._launch_recorder_ui, ("gpu-screen-recorder",)),
            (tr("Manage Packages", "前往套件与安装"), "system-software-install-symbolic",
             lambda: self.panel.select_control_tab("packages", subtab="suites")),
        ])
        gui_btn = action_grid.get_child_at(0, 0)
        if not recorder_gui and gui_btn is not None and gui_btn.get_sensitive():
            gui_btn.set_sensitive(False)
            gui_btn.set_tooltip_text(tr(
                "No graphical frontend found — install AUR gpu-screen-recorder-ui or gpu-screen-recorder-gtk",
                "未检测到图形录屏前端 — 请从 AUR 安装 gpu-screen-recorder-ui 或 gpu-screen-recorder-gtk",
            ))
        pack(rec, action_grid)
        pack(page, rec)
        return page

    def _build_clipboard(self, wide: bool) -> Gtk.Box:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        grid = pack(page, card_grid(wide, 12))

        clip = bento_card(tr("CLIPBOARD HISTORY & LOCK PRIVACY", "剪贴板历史与锁屏自动清空"),
                          tr("Controls live clipboard-image systemd watcher & lock-screen auto-wipe",
                             "实时控制图片剪贴板守护进程与锁屏自动清理隐私策略"),
                          icon_name="edit-paste-symbolic", live=True, requires=("cliphist",))
        pack(clip, omni_switch(self.panel, "capture.clip_store_images",
                               tr("Record copied images with thumbnails", "记录复制的图片并生成预览缩略图"),
                               tr("Starts/stops selandia-niri@clipboard-image.service immediately",
                                  "实时启停 selandia-niri@clipboard-image.service"))[0])
        pack(clip, omni_switch(self.panel, "capture.clip_wipe_on_lock",
                               tr("Auto-clear clipboard when screen locks", "锁屏时自动清空剪贴板与历史"),
                               tr("Executed automatically by lock_session.py before engaging swaylock",
                                  "由原生锁屏服务在锁屏前自动清空敏感剪贴板内容"))[0])
        pack(clip, omni_action_grid([
            (tr("Open Visual Clipboard", "打开可视化剪贴板"), "edit-paste-symbolic",
             lambda: self.panel.launch_external([self.panel.desktop_script(), "clipboard"])),
            (tr("Clear All History…", "清空全部历史…"), "edit-clear-all-symbolic",
             lambda: self.panel.launch_external([self.panel.desktop_script(), "clipboard-clear"])),
        ]))
        grid_add(grid, clip, full_width=True)
        return page

    def select_subtab(self, key: str | None):
        if key:
            self.subtabs.select(key, notify=True)

    def cycle_subtab(self, delta: int):
        self.subtabs.cycle(delta)

    def refresh(self):
        pass
