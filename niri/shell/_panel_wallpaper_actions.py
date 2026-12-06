"""Wallpaper apply, per-monitor target routing, Steam Workshop subscriptions, audio, and file chooser mixin."""
from __future__ import annotations

import logging
import sys

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk

from _panel_runtime import (
    is_steam_auth_sentinel,
    reload_app_theme,
    run_steam_auth_call,
    transient_window,
    widget_alive,
)
from i18n import tr
import steam_workshop as _default_sw
import wallpaper as _default_backend

_LOG = logging.getLogger(__name__)


def _backend():
    mod = sys.modules.get("wallpaper_controls")
    return getattr(mod, "backend", _default_backend) if mod is not None else _default_backend


def _sw():
    mod = sys.modules.get("wallpaper_controls")
    return getattr(mod, "sw", _default_sw) if mod is not None else _default_sw


class _WallpaperActionsMixin:
    """Playback apply, Steam Workshop subscription, download polling, and audio save methods."""

    def on_primary_action(self) -> None:
        if self.selected_remote is not None:
            remote = self.selected_remote
            if remote.get("installed") and remote.get("local_path"):
                self._apply_local_path(remote["local_path"])
            else:
                self._subscribe_remote(remote)
            return
        self.apply("live")

    def on_ok_clicked(self) -> None:
        """Wallpaper Engine OK button: apply pending selection if changed, then return cleanly."""
        if self.busy:
            return
        target_path = ""
        mode = "live"
        if self.selected is not None and self.live_button.get_sensitive():
            target_path = self.selected["path"]
        elif self.selected is not None and self.preview_button.get_sensitive():
            target_path = self.selected["path"]
            mode = "preview"
        elif (self.selected_remote is not None
              and self.selected_remote.get("installed")
              and self.selected_remote.get("local_path")):
            target_path = self.selected_remote["local_path"]

        if target_path and not self._is_path_active_on_target(target_path):
            if self.selected is not None:
                self.apply(mode, on_done=self._exit_to_control)
            else:
                self._apply_local_path(target_path, on_done=self._exit_to_control)
            return
        self._exit_to_control()

    def _is_path_active_on_target(self, path: str) -> bool:
        target_mon = getattr(self, "target_monitor", "")
        mon_cfg = getattr(self, "mon_cfg", None) or {}
        if target_mon and mon_cfg.get("layout") == "per-monitor":
            assigned = (mon_cfg.get("assignments") or {}).get(target_mon)
            return bool(assigned and assigned.get("path") == path)
        return bool(self.active_path and path == self.active_path)

    def _apply_local_path(self, path: str, mode: str = "live", *, on_done=None) -> None:
        if self.busy:
            return
        backend = _backend()
        assets = self.assets.get_text().strip()
        target_mon = getattr(self, "target_monitor", "")
        mon_cfg = getattr(self, "mon_cfg", None) or {}
        per_mon = bool(target_mon and mon_cfg.get("layout") == "per-monitor")
        self.busy = True
        self.availability()
        self.notice.set_text(
            tr(f"Assigning wallpaper to {target_mon}…", f"正在为 {target_mon} 应用壁纸…")
            if per_mon else tr("Applying wallpaper…", "正在应用壁纸…")
        )

        def work():
            if per_mon:
                assigns = dict(mon_cfg.get("assignments") or {})
                assigns[target_mon] = {"path": path, "mode": mode}
                return {"monitors": backend.configure_monitors({"layout": "per-monitor", "assignments": assigns})}
            return backend.activate(path, mode, assets=assets)

        def done(result):
            self.busy = False
            if isinstance(result, dict) and "monitors" in result:
                self.mon_cfg = result["monitors"]
                dv = getattr(self, "displays_view", None)
                if dv is not None:
                    dv.mon_cfg = result["monitors"]
                    dv._render_topology()
                self._sync_monitor_ui()
                self.notice.set_text(tr(f"Applied wallpaper on {target_mon}!", f"已为 {target_mon} 应用壁纸！"))
            else:
                warnings = result.get("warnings") or [] if isinstance(result, dict) else []
                self.notice.set_text("\n".join(warnings) or tr("Wallpaper applied!", "壁纸已切换生效！"))
            self.availability()
            reload_app_theme(self.panel, logger=_LOG)
            self.refresh_current()
            if callable(on_done):
                on_done()

        self.panel.work(work, done, self.failed, commit=True)

    def _subscribe_remote(self, remote: dict) -> None:
        sw = _sw()
        if not sw.load_session().get("authenticated"):
            self.prompt_steam_login(after=lambda: self._subscribe_remote(remote))
            return
        wid = remote["id"]
        self.busy = True
        self.availability()
        self.notice.set_text(tr(f"Subscribing #{wid}…", f"正在订阅 #{wid}…"))

        def op():
            res = run_steam_auth_call(lambda: sw.subscribe_item(wid), sw)
            if is_steam_auth_sentinel(res):
                return res
            return {"local_state": sw.local_workshop_state()}

        def done(res):
            self.busy = False
            if is_steam_auth_sentinel(res):
                self.availability()
                self.prompt_steam_login(after=lambda: self._subscribe_remote(remote))
                return
            remote["subscribed"] = True
            remote["downloading"] = True
            self._pending_downloads.add(wid)
            local_state = res.get("local_state") if isinstance(res, dict) else None
            if local_state is not None:
                self.workshop_browser.sync_local_statuses(local_state)
            self.availability()
            self._ensure_download_watcher()
            self.notice.set_text(tr("Subscribed! Steam is downloading…", "已订阅！Steam 后台下载中，完成后自动入库…"))

        def failed(err):
            self.busy = False
            self.availability()
            if isinstance(err, sw.SteamAuthRequiredError):
                self.prompt_steam_login(after=lambda: self._subscribe_remote(remote))
                return
            self.notice.set_text(tr("Subscribe failed: ", "订阅失败：") + str(err))

        self.panel.work(op, done, failed, commit=True)

    def on_unsubscribe_clicked(self) -> None:
        sw = _sw()
        wid, _ = self._current_workshop_identity()
        if not wid or self.busy:
            return
        if not sw.load_session().get("authenticated"):
            self.prompt_steam_login(after=self.on_unsubscribe_clicked)
            return
        if not self.preferences.confirm(tr(f"Unsubscribe Steam Workshop item #{wid}?", f"确定取消订阅创意工坊壁纸 #{wid}？")):
            return
        self.busy = True
        self.availability()

        def op():
            res = run_steam_auth_call(lambda: sw.unsubscribe_item(wid), sw)
            if is_steam_auth_sentinel(res):
                return res
            return {"local_state": sw.local_workshop_state()}

        def done(res):
            self.busy = False
            if is_steam_auth_sentinel(res):
                self.availability()
                self.prompt_steam_login(after=self.on_unsubscribe_clicked)
                return
            self._pending_downloads.discard(wid)
            if self.selected_remote and self.selected_remote.get("id") == wid:
                self.selected_remote["subscribed"] = False
                self.selected_remote["downloading"] = False
            local_state = res.get("local_state") if isinstance(res, dict) else None
            if local_state is not None:
                self.workshop_browser.sync_local_statuses(local_state)
            self.availability()
            self.notice.set_text(tr("Unsubscribed!", "已取消订阅，Steam 将自动同步清理。"))
            if self.stage_mode == "installed":
                if self._unsub_refresh_source is not None:
                    GLib.source_remove(self._unsub_refresh_source)
                    self._unsub_refresh_source = None

                def _delayed_refresh():
                    self._unsub_refresh_source = None
                    if widget_alive(self, self.panel) and self.get_parent() is not None and getattr(self, "_page_visible", False):
                        self.refresh()
                    return GLib.SOURCE_REMOVE

                self._unsub_refresh_source = GLib.timeout_add(2000, _delayed_refresh)

        def failed(err):
            self.busy = False
            self.availability()
            if isinstance(err, sw.SteamAuthRequiredError):
                self.prompt_steam_login(after=self.on_unsubscribe_clicked)
                return
            self.notice.set_text(tr("Unsubscribe failed: ", "取消订阅失败：") + str(err))

        self.panel.work(op, done, failed, commit=True)

    def _ensure_download_watcher(self) -> None:
        if self._download_watch_source is not None:
            return
        sw = _sw()

        def tick():
            if not self._pending_downloads or not self._page_visible or not widget_alive(self, self.panel):
                self._download_watch_source = None
                return GLib.SOURCE_REMOVE
            if getattr(self, "_download_poll_busy", False):
                return GLib.SOURCE_CONTINUE
            self._download_poll_busy = True

            def done(state):
                self._download_poll_busy = False
                if not widget_alive(self, self.panel):
                    return
                self.workshop_browser.sync_local_statuses(state)
                installed_map = state.get("installed") or {}
                finished = [
                    wid for wid in list(self._pending_downloads)
                    if installed_map.get(wid, {}).get("path")
                ]
                for wid in finished:
                    self._pending_downloads.discard(wid)
                    if self.selected_remote and self.selected_remote.get("id") == wid:
                        self.selected_remote["installed"] = True
                        self.selected_remote["downloading"] = False
                        self.selected_remote["local_path"] = installed_map[wid]["path"]
                if finished:
                    self.availability()
                    self.notice.set_text(tr(f"{len(finished)} new wallpaper(s) ready!", f"已有 {len(finished)} 张新壁纸下载完成！"))
                    self.refresh()

            def failed(_e):
                self._download_poll_busy = False

            self.panel.work(sw.local_workshop_state, done, failed)
            return GLib.SOURCE_CONTINUE

        self._download_watch_source = GLib.timeout_add(2500, tick)

    def on_open_folder(self) -> None:
        if self.selected is not None:
            self._open_path_folder(self.selected["path"])
        elif self.selected_remote and self.selected_remote.get("local_path"):
            self._open_path_folder(self.selected_remote["local_path"])

    def on_open_workshop_page(self) -> None:
        wid, _ = self._current_workshop_identity()
        _sw().open_in_steam(wid or None)

    def failed(self, error) -> None:
        self.busy = False
        self.availability()
        self.notice.set_text(str(error))

    def _schedule_audio_save(self) -> None:
        if self._audio_timer is not None:
            GLib.source_remove(self._audio_timer)
        self._audio_timer = GLib.timeout_add(220, self._flush_audio_save)

    def _flush_audio_save(self) -> bool:
        self._audio_timer = None
        if widget_alive(self, self.panel) and not self.busy:
            self.save_audio()
        return GLib.SOURCE_REMOVE

    def toggle_mute(self) -> None:
        if self.busy:
            return
        self.audio_mute.set_active(not self.audio_mute.get_active())

    def save_audio(self) -> None:
        if self.busy:
            return
        backend = _backend()
        audio = {"muted": self.audio_mute.get_active(), "volume": round(self.audio_volume.get_value())}
        self.busy = True
        self.availability()

        def done(result):
            self.busy = False
            self.availability()
            self._sync_footer_mute_btn()
            ok = bool(result.get("available")) if isinstance(result, dict) else False
            msg = tr("Volume synced live.", "音量已实时同步。") if ok else tr("Audio unavailable.", "音频不可用。")
            self.audio_notice.set_text(msg)
            self.notice.set_text(msg)

        self.panel.work(lambda: backend.set_audio(audio), done, self.failed, commit=True)

    def choose(self, folder: bool) -> None:
        if self.busy:
            return
        backend = _backend()
        dialog = Gtk.FileChooserDialog(
            title=tr("Choose wallpaper folder" if folder else "Open wallpaper", "选择壁纸目录" if folder else "打开本地壁纸"),
            transient_for=transient_window(self.panel),
            action=Gtk.FileChooserAction.SELECT_FOLDER if folder else Gtk.FileChooserAction.OPEN,
        )
        dialog.add_buttons(tr("Cancel", "取消"), Gtk.ResponseType.CANCEL, tr("Select", "选择"), Gtk.ResponseType.OK)
        dialog.set_local_only(True)
        if not folder:
            file_filter = Gtk.FileFilter()
            file_filter.set_name(tr("Images, videos or project.json", "图片、视频或 project.json"))
            for suffix in sorted(backend.IMAGES | backend.VIDEOS):
                file_filter.add_pattern("*" + suffix)
                file_filter.add_pattern("*" + suffix.upper())
            file_filter.add_pattern("project.json")
            dialog.add_filter(file_filter)
        response = dialog.run()
        path = dialog.get_filename()
        dialog.destroy()
        if response != Gtk.ResponseType.OK or not path:
            return
        if folder:
            self.busy = True
            self.panel.work(lambda: backend.add_root(path), lambda _: self.folder_added(), self.failed, commit=True)
        else:
            def done(item):
                row = self.add_item(item)
                self.set_stage("installed")
                self.search.set_text("")
                self.list.show_all()
                self.grid.show_all()
                self.list.select_row(row)
                self.filter_changed()

            self.panel.work(lambda: backend.describe(path), done, self.failed)

    def folder_added(self) -> None:
        self.busy = False
        self.settings_view.refresh_folders()
        self.refresh()

    def apply(self, mode: str = "live", *, on_done=None) -> None:
        if not self.selected or self.busy:
            return
        self._apply_local_path(self.selected["path"], mode, on_done=on_done)
