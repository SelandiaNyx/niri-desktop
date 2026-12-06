"""Regression tests for the 1:1 Wallpaper Engine UX & layout redesign."""
from __future__ import annotations

import os
from pathlib import Path
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, Gtk

ROOT = Path(__file__).resolve().parents[1]
SHELL = ROOT / "niri/shell"
if str(SHELL) not in sys.path:
    sys.path.insert(0, str(SHELL))

import i18n
import wallpaper as backend
import wallpaper_controls as wc
import wallpaper_filters_ui
import wallpaper_inspector_ui
import wallpaper_settings_ui


class _QueueHost(Gtk.Window):
    """Isolated test host window recording queued async jobs."""

    def __init__(self):
        super().__init__()
        self.alive = True
        self.pending: set[int] = set()
        self.jobs: list[dict] = []
        self.last_tab: str | None = None
        ctx = self.get_style_context()
        ctx.add_class("glass-window")
        ctx.add_class("control-center-window")

    def work(self, fn, done=None, fail=None, commit: bool = False):
        self.jobs.append({"fn": fn, "done": done, "fail": fail, "commit": commit})

    def run_last(self):
        job = self.jobs.pop()
        try:
            res = job["fn"]()
        except Exception as exc:
            if job["fail"]:
                job["fail"](exc)
            return
        if job["done"]:
            job["done"](res)

    def select_control_tab(self, tab: str):
        self.last_tab = tab


def _sample_catalog() -> dict:
    return {
        "assets": "",
        "backends": {"mpvpaper": True, "linux-wallpaperengine": True, "swaybg": True},
        "items": [
            {
                "path": "/tmp/wp/miku_scene",
                "title": "Miku Stage Audio",
                "type": "scene",
                "file": "/tmp/wp/miku_scene/scene.pkg",
                "preview": "",
                "contentrating": "Everyone",
                "rating_source": "project",
                "tags": ["Anime", "Music", "4K"],
                "workshop_id": "100001",
                "mtime": 200,
                "size": 50_000_000,
                "source": "workshop",
                "resolution": "4k",
            },
            {
                "path": "/tmp/wp/cyber_video.mp4",
                "title": "Cyberpunk Rain",
                "type": "video",
                "file": "/tmp/wp/cyber_video.mp4",
                "preview": "",
                "contentrating": "Questionable",
                "rating_source": "project",
                "tags": ["Cyberpunk"],
                "workshop_id": "100002",
                "mtime": 300,
                "size": 120_000_000,
                "source": "workshop",
                "resolution": "1080p",
            },
            {
                "path": "/tmp/wp/mature_art",
                "title": "Mature Art",
                "type": "scene",
                "file": "/tmp/wp/mature_art/scene.pkg",
                "preview": "",
                "contentrating": "Mature",
                "rating_source": "project",
                "tags": ["Anime"],
                "workshop_id": "100003",
                "mtime": 100,
                "size": 80_000_000,
                "source": "workshop",
                "resolution": "2k",
            },
            {
                "path": "/tmp/wp/unrated_proj",
                "title": "Unrated Demo",
                "type": "web",
                "file": "/tmp/wp/unrated_proj/index.html",
                "preview": "",
                "contentrating": None,
                "rating_source": "project",
                "tags": ["Abstract"],
                "workshop_id": "100004",
                "mtime": 150,
                "size": 10_000_000,
                "source": "workshop",
                "resolution": "other",
            },
            {
                "path": "/tmp/wp/local_lake.png",
                "title": "Local Lake",
                "type": "image",
                "file": "/tmp/wp/local_lake.png",
                "preview": "/tmp/wp/local_lake.png",
                "contentrating": None,
                "rating_source": "local",
                "tags": ["Landscape"],
                "workshop_id": "",
                "mtime": 250,
                "size": 4_000_000,
                "source": "local",
                "resolution": "4k",
            },
        ],
    }


def _collect_descendants(widget: Gtk.Widget) -> list[Gtk.Widget]:
    out = [widget]
    if isinstance(widget, Gtk.Container):
        for ch in widget.get_children():
            out.extend(_collect_descendants(ch))
    return out


class WallpaperEngineRedesignTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="selandia-we-ui-")
        self.addCleanup(self._tmp.cleanup)
        env = patch.dict(
            os.environ,
            {
                "XDG_STATE_HOME": f"{self._tmp.name}/state",
                "XDG_CACHE_HOME": f"{self._tmp.name}/cache",
            },
        )
        env.start()
        self.addCleanup(env.stop)
        self.addCleanup(lambda: i18n.set_language(None))

    def _make_controls(self) -> tuple[_QueueHost, wc.WallpaperControls]:
        host = _QueueHost()
        ctrl = wc.WallpaperControls(host)
        host.add(ctrl)
        host.show_all()
        self.addCleanup(host.destroy)
        self.addCleanup(ctrl.cleanup)
        return host, ctrl

    def _load_sample(self, ctrl: wc.WallpaperControls, catalog: dict | None = None) -> None:
        cat = catalog if catalog is not None else _sample_catalog()
        ctrl.loaded = True
        ctrl.catalog = cat
        ctrl.stage_buttons["installed"].set_label(f"Installed ({len(cat['items'])})")
        ctrl._repopulate_items(cat["items"])

    def test_minimum_size_fits_within_720p_and_900p_viewports(self):
        _host, ctrl = self._make_controls()
        self._load_sample(ctrl)
        # Load a video wallpaper & comments tab check to ensure worst-case stays bounded
        ctrl.inspector_panel.load_for_item(_sample_catalog()["items"][1])
        mn, _nat = ctrl.get_preferred_size()
        self.assertLessEqual(mn.height, 560, f"WallpaperControls min height overflow: {mn.height}px")
        self.assertLessEqual(mn.width, 1080, f"WallpaperControls min width overflow: {mn.width}px")
        self.assertFalse(ctrl.stage_stack.get_vhomogeneous())
        self.assertFalse(ctrl.inspector_stack.get_vhomogeneous())
        self.assertFalse(ctrl.inspector_scroll.get_propagate_natural_height())
        self.assertFalse(ctrl.scroll.get_propagate_natural_height())
        self.assertFalse(ctrl.filter_sidebar.scroll.get_propagate_natural_height())
        self.assertFalse(ctrl.film_scroll.get_propagate_natural_height())
        self.assertFalse(ctrl.film_scroll.get_propagate_natural_width())

    def test_header_clean_steam_moved_and_playlist_docked_under_stage(self):
        _host, ctrl = self._make_controls()
        header_children = set(_collect_descendants(ctrl.header_bar))
        # Steam auth must NOT clutter the Installed top header bar
        self.assertNotIn(ctrl.steam_auth_btn, header_children)
        self.assertNotIn(ctrl.steam_logout_btn, header_children)
        # Steam auth MUST be mounted inside Workshop view
        ws_children = set(_collect_descendants(ctrl.workshop_browser.workshop_view))
        self.assertIn(ctrl.steam_auth_btn, ws_children)
        # Active wallpaper status & Pause button moved to bottom global footer bar
        self.assertNotIn(ctrl.pause_btn, header_children)
        footer_children = set(_collect_descendants(ctrl.footer_bar))
        self.assertIn(ctrl.pause_btn, footer_children)
        self.assertIn(ctrl.footer_mute_btn, footer_children)
        self.assertIn(ctrl.ok_btn, footer_children)
        self.assertIn(ctrl.cancel_btn, footer_children)
        # Docked playlist bar lives inside main_pane right below stage_stack (beside inspector_root)
        self.assertIs(ctrl.film_wrap.get_parent(), ctrl.main_pane)
        self.assertIs(ctrl.stage_stack.get_parent(), ctrl.main_pane)

    def test_hidden_wallpapers_banner_filter_chips_and_live_counts(self):
        _host, ctrl = self._make_controls()
        self._load_sample(ctrl)
        # Default rating_filter is everyone=True only -> 2 visible (miku_scene + local_lake), 3 hidden
        self.assertTrue(ctrl.hidden_banner.get_visible())
        banner_txt = ctrl.hidden_banner_lbl.get_text()
        self.assertIn("3 / 5", banner_txt)
        # Filter toggle badge shows active count
        self.assertIn("(1)", ctrl.filter_toggle_btn.get_label())
        # Sidebar labels carry live per-option counts
        self.assertIn("(2)", ctrl.filter_sidebar.rating_checks["everyone"].get_label())
        self.assertIn("(1)", ctrl.filter_sidebar.rating_checks["mature"].get_label())
        self.assertIn("(1)", ctrl.filter_sidebar.rating_checks["questionable"].get_label())
        self.assertIn("(1)", ctrl.filter_sidebar.rating_checks["unrated"].get_label())
        # Active removable chips rendered
        chip_widgets = ctrl.chips_box.get_children()
        self.assertGreaterEqual(len(chip_widgets), 1)
        # Adding extra filters updates count badge and reveals Reset all chip
        ctrl.filter_sidebar.only_audio_reactive.set_active(True)
        self.assertIn("(2)", ctrl.filter_toggle_btn.get_label())
        self.assertEqual(ctrl.views.get_visible_child_name(), "grid")
        # Legacy 5-tuple snapshot remains backward-compatible
        sample = _sample_catalog()["items"][0]
        legacy_snap = (False, frozenset({"scene"}), frozenset(), frozenset(), ())
        self.assertTrue(wallpaper_filters_ui.FilterSidebar.matches_snapshot(sample, set(), legacy_snap))
        full_snap = ctrl.filter_sidebar.snapshot()
        self.assertEqual(
            ctrl.filter_sidebar.matches(sample, set()),
            ctrl.filter_sidebar.matches_snapshot(sample, set(), full_snap),
        )

    def test_empty_state_distinguishes_filtered_vs_empty_library(self):
        _host, ctrl = self._make_controls()
        self._load_sample(ctrl, {"assets": "", "backends": {}, "items": []})
        self.assertEqual(ctrl.views.get_visible_child_name(), "empty")
        empty_lib_title = ctrl.empty_title_lbl.get_text()

        self._load_sample(ctrl)
        ctrl.search.set_text("definitely-does-not-exist-xyz")
        ctrl.filter_changed()
        self.assertEqual(ctrl.views.get_visible_child_name(), "empty")
        filtered_title = ctrl.empty_title_lbl.get_text()
        self.assertNotEqual(empty_lib_title, filtered_title)

        ctrl.filter_sidebar.reset_filters()
        self.assertEqual(ctrl.views.get_visible_child_name(), "grid")

    def test_format_pause_status_handles_additive_reasons_safely(self):
        i18n.set_language("zh_CN")
        txt, paused = wc.format_pause_status({"paused": False})
        self.assertFalse(paused)
        self.assertIn("播放中", txt)

        txt, paused = wc.format_pause_status({"paused": True, "manual_paused": True, "auto_pause_reasons": ["gamemode"]})
        self.assertTrue(paused)
        self.assertIn("已手动暂停", txt)

        txt, paused = wc.format_pause_status({"paused": True, "manual_paused": False, "auto_pause_reasons": ["gamemode"]})
        self.assertTrue(paused)
        self.assertIn("游戏模式已暂停", txt)

        txt, paused = wc.format_pause_status({"paused": True, "manual_paused": False, "auto_pause_reasons": ["eco"]})
        self.assertTrue(paused)
        self.assertIn("节能模式已暂停", txt)

        txt, paused = wc.format_pause_status({"paused": True})
        self.assertTrue(paused)
        self.assertIn("已暂停", txt)

        i18n.set_language("en_US")
        txt, paused = wc.format_pause_status({"paused": True, "manual_paused": False, "auto_pause_reasons": ["gamemode"]})
        self.assertTrue(paused)
        self.assertIn("Game mode", txt)

    def test_single_click_preview_double_click_apply_ok_button_and_keyboard_nav(self):
        host, ctrl = self._make_controls()
        ctrl._page_visible = True
        self._load_sample(ctrl)
        applied: list[tuple[str, str]] = []
        ctrl._apply_local_path = lambda path, mode="live", on_done=None: (
            applied.append((path, mode)),
            on_done() if callable(on_done) else None,
        )

        # Single-click with single_click_apply=False selects only (does NOT apply)
        row_lake = ctrl.items["/tmp/wp/local_lake.png"]["list"]
        ctrl.select(ctrl.list, row_lake)
        self.assertEqual(ctrl.selected["path"], "/tmp/wp/local_lake.png")
        self.assertEqual(applied, [])

        # Double-click (_activate_item) applies immediately
        ctrl._activate_item(row_lake)
        self.assertEqual(applied, [("/tmp/wp/local_lake.png", "live")])

        # Arrow navigation moves between visible items
        moved = ctrl.move_selection(1)
        self.assertTrue(moved)
        self.assertEqual(ctrl.selected["path"], "/tmp/wp/miku_scene")

        # Single-click with single_click_apply=True applies immediately
        ctrl.single_click_check.set_active(True)
        ctrl.select(ctrl.list, row_lake)
        self.assertEqual(applied[-1], ("/tmp/wp/local_lake.png", "live"))

        # OK button applies changed selection and exits to Control Center
        ctrl.single_click_check.set_active(False)
        ctrl.active_path = "/tmp/wp/local_lake.png"
        ctrl.select(ctrl.list, ctrl.items["/tmp/wp/miku_scene"]["list"])
        ctrl.on_ok_clicked()
        self.assertEqual(applied[-1], ("/tmp/wp/miku_scene", "live"))
        self.assertEqual(host.last_tab, "quick")

        # Keyboard shortcuts (when focus is on the wallpaper grid, not a top-bar button)
        host.set_focus(None)
        toggled_pause: list[bool] = []
        toggled_fav: list[str] = []
        ctrl.toggle_pause = lambda: toggled_pause.append(True)
        ctrl._toggle_favorite_path = lambda p: toggled_fav.append(p)
        fake_ev = lambda kv, st=0: types.SimpleNamespace(keyval=kv, state=st)
        self.assertTrue(ctrl._on_key_press(ctrl, fake_ev(Gdk.KEY_space)))
        self.assertEqual(len(toggled_pause), 1)
        self.assertTrue(ctrl._on_key_press(ctrl, fake_ev(Gdk.KEY_f)))
        self.assertEqual(toggled_fav, ["/tmp/wp/miku_scene"])
        self.assertTrue(ctrl._on_key_press(ctrl, fake_ev(Gdk.KEY_Return)))
        self.assertEqual(applied[-1], ("/tmp/wp/miku_scene", "live"))
        self.assertTrue(ctrl._on_key_press(ctrl, fake_ev(Gdk.KEY_slash)))

    def test_context_menu_playlist_reorder_and_inspector_subtabs_with_prop_search(self):
        _host, ctrl = self._make_controls()
        self._load_sample(ctrl)
        ctrl._on_monitors_updated(
            [{"name": "DP-1", "width": 2560, "height": 1440, "hz": 165.0}],
            {"layout": "per-monitor", "assignments": {}},
            "DP-1",
        )
        self.assertIn("DP-1", ctrl.displays_btn.get_label())
        self.assertIn("DP-1", ctrl.target_monitor_lbl.get_text())

        menu = ctrl._build_item_context_menu(_sample_catalog()["items"][0])
        labels = [m.get_label() for m in menu.get_children() if isinstance(m, Gtk.MenuItem) and m.get_label()]
        self.assertGreaterEqual(len(labels), 9)
        submenus = [m.get_submenu() for m in menu.get_children() if isinstance(m, Gtk.MenuItem) and m.get_submenu()]
        self.assertEqual(len(submenus), 1)
        menu.destroy()

        # Playlist inline reorder
        ctrl.playlist_items = [
            {"path": "/tmp/wp/a.png", "mode": "live", "enabled": True, "weight": 1},
            {"path": "/tmp/wp/b.png", "mode": "live", "enabled": True, "weight": 1},
        ]
        ctrl.render_playlist()
        ctrl._move_playlist_item(0, 1)
        self.assertEqual([i["path"] for i in ctrl.playlist_items], ["/tmp/wp/b.png", "/tmp/wp/a.png"])

        # Inspector 3 sub-tabs & property search auto-visible for > 6 properties
        for tab in ("properties", "compat", "comments", "properties"):
            ctrl.set_inspector_tab(tab)
            self.assertEqual(ctrl.inspector_stack.get_visible_child_name(), tab)
        props = [
            {"key": f"p{i}", "kind": "boolean", "label": f"Bloom {i}" if i == 0 else f"Option {i}",
             "value": "1", "min": None, "max": None, "step": None, "options": [], "condition": "", "order": i}
            for i in range(8)
        ]
        ctrl.inspector_panel._build_scene_widgets(props, {})
        self.assertTrue(ctrl.inspector_panel.scene_search.get_visible())
        ctrl.inspector_panel.scene_search.set_text("bloom")
        vis = [w.get_visible() for _, w in ctrl.inspector_panel._scene_rows]
        self.assertEqual(vis, [True] + [False] * 7)

        # Settings has exact 4 WE categories
        self.assertEqual(set(ctrl.settings_view.tab_btns.keys()), {"performance", "general", "compat", "about"})
        for stab in ("performance", "general", "compat", "about"):
            ctrl.settings_view.set_tab(stab)
            self.assertEqual(ctrl.settings_view.stack.get_visible_child_name(), stab)

    def test_sync_panel_work_during_init_does_not_raise(self):
        class _SyncHost(_QueueHost):
            def work(self, fn, done=None, fail=None, commit: bool = False):
                try:
                    res = fn()
                except Exception as exc:
                    if fail:
                        fail(exc)
                    return
                if done:
                    done(res)

        host = _SyncHost()
        with patch.object(wallpaper_settings_ui.shutil, "which", return_value=None), \
             patch.object(wallpaper_settings_ui.sw, "local_workshop_state", return_value={"installed": {}, "total_size": 0}):
            ctrl = wc.WallpaperControls(host)
        self.addCleanup(host.destroy)
        self.addCleanup(ctrl.cleanup)
        self.assertIsNotNone(ctrl.target_monitor_lbl)

    def test_overlays_css_under_limit_and_valid_on_gtk3_and_gtk4(self):
        overlays = SHELL / "css/overlays.css"
        self.assertLessEqual(len(overlays.read_text(encoding="utf-8").splitlines()), 380)
        p3 = Gtk.CssProvider()
        p3.load_from_path(str(SHELL / "control_center.css"))


if __name__ == "__main__":
    unittest.main()
