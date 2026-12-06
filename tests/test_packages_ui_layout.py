"""Regression & real GTK 3.0 layout tests for the Software Suites page."""
from __future__ import annotations

import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import time
import unittest
from unittest.mock import patch

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk

ROOT = Path(__file__).resolve().parents[1]
SHELL_DIR = ROOT / "niri/shell"
sys.path.insert(0, str(SHELL_DIR))

import i18n
import panel_packages
import software_deps


class _StubPanel:
    def __init__(self, width: int = 1280) -> None:
        self.panel_width = width
        self.jobs: list[tuple] = []
        self.feedbacks: list[tuple[str, bool]] = []
        self.launched: list[list[str]] = []

    def work(self, task, done=None, failed=None, commit: bool = False) -> None:
        self.jobs.append((task, done, failed, commit))

    def feedback(self, msg: str, error: bool = False) -> None:
        self.feedbacks.append((str(msg), bool(error)))

    def launch_external(self, cmd: list[str]) -> None:
        self.launched.append(list(cmd))

    def desktop_script(self) -> str:
        return "/bin/true"


def _all_full_packages() -> set[str]:
    defs = software_deps.suite_definitions()
    return set(defs["full"]["repo"]) | set(defs["full"]["aur"])


def _base_packages() -> set[str]:
    defs = software_deps.suite_definitions()
    return set(defs["base"]["repo"]) | set(defs["base"]["aur"])


class TestSoftwareDepsOverview(unittest.TestCase):
    def tearDown(self) -> None:
        i18n.set_language(None)

    def test_suite_order_and_complete_bilingual_catalog_coverage(self) -> None:
        defs = software_deps.suite_definitions()
        self.assertEqual(set(software_deps.SUITE_ORDER), set(defs.keys()))
        self.assertEqual(len(software_deps.SUITE_ORDER), len(set(software_deps.SUITE_ORDER)))
        for sid, spec in defs.items():
            self.assertTrue(spec.get("icon"), f"Suite {sid} missing icon name")

        catalog = software_deps.package_catalog_index()
        full_pkgs = _all_full_packages()
        missing_meta = sorted(p for p in full_pkgs if p not in catalog)
        self.assertEqual(missing_meta, [], f"Packages missing role metadata: {missing_meta}")
        for pkg in full_pkgs:
            entry = catalog[pkg]
            self.assertTrue(entry["role_en"].strip(), f"{pkg} missing role_en")
            self.assertTrue(entry["role_zh"].strip(), f"{pkg} missing role_zh")

    def test_suites_overview_counts_and_yay_alternate(self) -> None:
        full_pkgs = _all_full_packages()
        ov_all = software_deps.suites_overview(installed_pkgs=full_pkgs)
        self.assertTrue(ov_all["all_ready"])
        self.assertEqual(ov_all["suites_ready"], ov_all["suites_total"])
        self.assertEqual(ov_all["suites_pending"], 0)
        self.assertEqual(ov_all["unique_missing"], 0)
        self.assertEqual(ov_all["unique_installed"], ov_all["unique_total"])

        # Replacing paru with yay must still report 100% ready.
        yay_pkgs = (full_pkgs - {"paru"}) | {"yay"}
        ov_yay = software_deps.suites_overview(installed_pkgs=yay_pkgs)
        self.assertTrue(ov_yay["all_ready"])
        self.assertEqual(ov_yay["unique_missing"], 0)

        # Partial state (base only)
        base_pkgs = _base_packages()
        ov_partial = software_deps.suites_overview(installed_pkgs=base_pkgs)
        self.assertFalse(ov_partial["all_ready"])
        self.assertTrue(ov_partial["suites"]["base"]["all_installed"])
        self.assertFalse(ov_partial["suites"]["full"]["all_installed"])
        self.assertEqual(
            ov_partial["missing_required"] + ov_partial["missing_optional"],
            ov_partial["unique_missing"],
        )

        # Empty state
        ov_empty = software_deps.suites_overview(installed_pkgs=set())
        self.assertEqual(ov_empty["suites_ready"], 0)
        self.assertEqual(ov_empty["unique_installed"], 0)
        self.assertEqual(ov_empty["unique_missing"], ov_empty["unique_total"])

    def test_suite_package_items_orders_missing_first_alphabetically(self) -> None:
        i18n.set_language("zh_CN")
        st = software_deps.suite_status("experience_boost", installed_pkgs={"btop", "satty"})
        rows = software_deps.suite_package_items(st)
        self.assertEqual(len(rows), st["total"])
        seen_installed = False
        for row in rows:
            if row["installed"]:
                seen_installed = True
            else:
                self.assertFalse(seen_installed, "Missing package appeared after installed package")
            self.assertIn(row["source"], ("repo", "aur"))
            self.assertTrue(row["role"])


class TestPackagesPageSuiteBehavior(unittest.TestCase):
    def tearDown(self) -> None:
        i18n.set_language(None)

    def _make_page(self, pkgs: set[str], *, width: int = 1280, redundant: list[dict] | None = None):
        panel = _StubPanel(width=width)
        with patch.object(panel_packages.software_deps, "installed_pacman_packages", return_value=set(pkgs)), \
             patch.object(panel_packages.software_deps, "detect_redundant_packages", return_value=list(redundant or [])):
            page = panel_packages.PackagesPage(panel)
        self.addCleanup(page.destroy)
        return page, panel

    def test_all_installed_defaults_collapsed_lazy_and_hides_install_buttons(self) -> None:
        i18n.set_language("zh_CN")
        full_pkgs = _all_full_packages()
        page, _ = self._make_page(full_pkgs)

        self.assertEqual(set(page.suite_cards.keys()), set(software_deps.SUITE_ORDER))
        for sid in software_deps.SUITE_ORDER:
            self.assertIsNone(page.suite_install_buttons[sid])
            self.assertIn("installed", page.suite_disclosures[sid])
            self.assertNotIn("missing", page.suite_disclosures[sid])
            self.assertFalse(page.suite_disclosures[sid]["installed"].get_active())

        # Collapsed sections must not materialize FlowBox rows prematurely.
        self.assertEqual(len(page._suite_pkg_flows), 0)
        self.assertIn("全部套件已就绪", page.overview_status_badge.get_text())

        # Expand all materializes all 7 suite FlowBoxes (118 tiles for full).
        page.toggle_expand_all_btn.clicked()
        self.assertEqual(len(page._suite_pkg_flows), 7)
        self.assertEqual(len(page._suite_pkg_flows[0].get_children()), len(full_pkgs))
        for sid in software_deps.SUITE_ORDER:
            self.assertTrue(page.suite_disclosures[sid]["installed"].get_active())

        # Clicking again collapses ready suites back.
        page.toggle_expand_all_btn.clicked()
        for sid in software_deps.SUITE_ORDER:
            self.assertFalse(page.suite_disclosures[sid]["installed"].get_active())

    def test_partial_install_expands_missing_and_collapses_installed(self) -> None:
        base_pkgs = _base_packages()
        page, _ = self._make_page(base_pkgs)

        # Base is 100% installed -> collapsed.
        self.assertIsNone(page.suite_install_buttons["base"])
        self.assertFalse(page.suite_disclosures["base"]["installed"].get_active())

        # Full is partially installed -> missing expanded (preview capped), installed collapsed.
        self.assertIsNotNone(page.suite_install_buttons["full"])
        self.assertTrue(page.suite_disclosures["full"]["missing"].get_active())
        self.assertFalse(page.suite_disclosures["full"]["installed"].get_active())

        full_flow = page._suite_pkg_flows[0]
        full_missing = len(_all_full_packages()) - len(base_pkgs)
        self.assertGreater(full_missing, panel_packages._DEFAULT_MISSING_PREVIEW)
        self.assertEqual(len(full_flow.get_children()), panel_packages._DEFAULT_MISSING_PREVIEW)

        # Expand all then collapse ready preserves partial suite's missing disclosure open.
        page.toggle_expand_all_btn.clicked()
        self.assertTrue(page.suite_disclosures["base"]["installed"].get_active())
        self.assertTrue(page.suite_disclosures["full"]["installed"].get_active())

        page.toggle_expand_all_btn.clicked()
        self.assertFalse(page.suite_disclosures["base"]["installed"].get_active())
        self.assertFalse(page.suite_disclosures["full"]["installed"].get_active())
        self.assertTrue(page.suite_disclosures["full"]["missing"].get_active())

    def test_filters_search_and_empty_states(self) -> None:
        i18n.set_language("en_US")
        full_pkgs = _all_full_packages()
        page, _ = self._make_page(full_pkgs)

        page.set_suite_filter("pending")
        self.assertEqual(len(page.suite_cards), 0)
        self.assertTrue(page.suites_empty_card.get_visible())
        self.assertFalse(page.hero_suites_grid.get_visible())
        self.assertFalse(page.addon_suites_grid.get_visible())

        page._suites_empty_reset_btn.clicked()
        self.assertEqual(len(page.suite_cards), 7)
        self.assertFalse(page.suites_empty_card.get_visible())

        # Package-level search narrows suites and auto-expands matches.
        page.suite_search_entry.set_text("mangohud")
        page.suite_search_entry.emit("search-changed")
        self.assertIn("gaming_perf", page.suite_cards)
        self.assertIn("full", page.suite_cards)
        self.assertNotIn("base", page.suite_cards)
        self.assertTrue(page.suite_disclosures["gaming_perf"]["installed"].get_active())

        # Unmatched query renders empty card cleanly, and Clear resets immediately.
        page.suite_search_entry.set_text("no-such-pkg-xyz-999")
        page.suite_search_entry.emit("search-changed")
        self.assertEqual(len(page.suite_cards), 0)
        self.assertTrue(page.suites_empty_card.get_visible())

        page._suites_empty_reset_btn.clicked()
        self.assertEqual(page.suite_search_entry.get_text(), "")
        self.assertEqual(len(page.suite_cards), 7)
        self.assertFalse(page.suites_empty_card.get_visible())

    def test_rescan_resets_grid_cursors_and_attaches_at_column_zero(self) -> None:
        full_pkgs = _all_full_packages()
        page, panel = self._make_page(full_pkgs)

        for _ in range(4):
            page.render_suites(installed_pkgs=full_pkgs, redundant_pkgs=[])

        for grid, ids in (
            (page.hero_suites_grid, software_deps.HERO_SUITE_IDS),
            (page.addon_suites_grid, software_deps.ADDON_SUITE_IDS),
        ):
            self.assertEqual(grid._row, 0)
            self.assertEqual(grid._col, 0)
            self.assertEqual(grid._row_parity, 0)
            for expected_row, sid in enumerate(ids):
                card = page.suite_cards[sid]
                self.assertEqual(grid.child_get_property(card, "left-attach"), 0)
                self.assertEqual(grid.child_get_property(card, "top-attach"), expected_row)
                self.assertEqual(grid.child_get_property(card, "width"), 1)

        # Async rescan error surfaces error bar; subsequent success clears it.
        page._refresh_suites_async()
        self.assertEqual(len(panel.jobs), 1)
        _task, _done, failed, _commit = panel.jobs.pop()
        failed(OSError("pacman db unreadable"))
        self.assertTrue(page.suites_error_bar.get_visible())
        self.assertTrue(page.overview_status_badge.get_style_context().has_class("err"))

        page.render_suites(installed_pkgs=full_pkgs, redundant_pkgs=[])
        self.assertFalse(page.suites_error_bar.get_visible())
        self.assertTrue(page.overview_status_badge.get_style_context().has_class("ok"))

    def test_render_2tuple_3tuple_and_redundant_sync(self) -> None:
        full_pkgs = _all_full_packages()
        page, panel = self._make_page(full_pkgs, redundant=[])
        self.assertEqual(len(page.suites_redundant_box.get_children()), 1)

        pkg = {"installed_count": 118, "orphans": [], "cache_bytes": 512, "cache_files": 1, "updates_checked": False}
        dk = {"installed": False, "running": False, "containers": [], "error": ""}
        items = [{"package": "blueman", "replaced_by": "BlueZ Control Center"}]

        with patch.object(panel_packages.software_deps, "detect_redundant_packages", side_effect=AssertionError("sync call")):
            page._render((pkg, dk, items))
        self.assertGreaterEqual(len(page.redundant_box.get_children()), 2)
        self.assertGreaterEqual(len(page.suites_redundant_box.get_children()), 2)

        with patch.object(panel_packages.software_deps, "detect_redundant_packages", return_value=[]):
            page._render((pkg, dk))
        self.assertEqual(len(page.redundant_box.get_children()), 1)
        self.assertEqual(len(page.suites_redundant_box.get_children()), 1)

        # RuntimeError (e.g. disabled multilib) reports cleanly via panel.feedback.
        st = software_deps.suite_status("gaming_perf", installed_pkgs=set())
        with patch.object(panel_packages.software_deps, "run_terminal_install", side_effect=RuntimeError("enable multilib")):
            page._run_suite_install(st)
        self.assertTrue(any("enable multilib" in msg for msg, _err in panel.feedbacks))

    def test_components_css_budget_and_gtk3_gtk4_validation(self) -> None:
        comp_css = SHELL_DIR / "css/components.css"
        self.assertLessEqual(len(comp_css.read_text(encoding="utf-8").splitlines()), 380)

        errs: list[str] = []
        for path in (SHELL_DIR / "style.css", SHELL_DIR / "control_center.css", comp_css):
            prov = Gtk.CssProvider()
            prov.connect("parsing-error", lambda _p, s, e, fn=path.name: errs.append(f"{fn}:{s.get_start_line()+1}: {e.message}"))
            prov.load_from_path(str(path))
        self.assertEqual(errs, [])

        gtk4_probe = subprocess.run(
            [
                sys.executable, "-B", "-c",
                "import gi, sys\n"
                "try:\n"
                "    gi.require_version('Gtk', '4.0')\n"
                "    from gi.repository import Gtk\n"
                "except (ImportError, ValueError):\n"
                "    sys.exit(0)\n"
                "errs = []\n"
                "for f in sys.argv[1:]:\n"
                "    p = Gtk.CssProvider()\n"
                "    p.connect('parsing-error', lambda _p, s, e, fn=f: errs.append(f'{fn}:{s.get_start_line()+1}: {e.message}'))\n"
                "    p.load_from_path(f)\n"
                "if errs:\n"
                "    sys.exit('\\n'.join(errs))\n",
                str(SHELL_DIR / "style.css"),
                str(SHELL_DIR / "control_center.css"),
                str(comp_css),
            ],
            capture_output=True,
            text=True,
            timeout=10,
        )
        self.assertEqual(gtk4_probe.returncode, 0, gtk4_probe.stderr or gtk4_probe.stdout)


class TestPackagesBroadwayAllocationAudit(unittest.TestCase):
    @unittest.skipUnless(shutil.which("broadwayd"), "broadwayd not installed")
    def test_real_gtk3_allocations_aligned_without_overlap_or_overflow(self) -> None:
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            raw_port = sock.getsockname()[1]
        display_num = max(20, raw_port - 8080)
        port = 8080 + display_num
        proc = subprocess.Popen(
            ["broadwayd", "--address=127.0.0.1", f"--port={port}", f":{display_num}"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        try:
            for _ in range(50):
                try:
                    with socket.create_connection(("127.0.0.1", port), timeout=0.1):
                        break
                except OSError:
                    time.sleep(0.04)

            env = dict(
                os.environ,
                GDK_BACKEND="broadway",
                BROADWAY_DISPLAY=f":{display_num}",
                NO_AT_BRIDGE="1",
            )
            audit_script = f"""
import sys, time
from pathlib import Path
root = Path({str(ROOT)!r})
sys.path.insert(0, str(root / "niri/shell"))
import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, Gtk
import i18n, panel_packages, software_deps

screen = Gdk.Screen.get_default()
for rel in ("niri/shell/style.css", "niri/shell/control_center.css"):
    prov = Gtk.CssProvider()
    prov.load_from_path(str(root / rel))
    Gtk.StyleContext.add_provider_for_screen(screen, prov, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)

class StubPanel:
    def __init__(self, width): self.panel_width = width
    def work(self, *a, **kw): pass
    def feedback(self, *a, **kw): pass
    def launch_external(self, *a, **kw): pass
    def desktop_script(self): return "/bin/true"

def pump(ms=55):
    end = time.monotonic() + ms / 1000.0
    while time.monotonic() < end:
        while Gtk.events_pending():
            Gtk.main_iteration_do(False)
        time.sleep(0.004)

def check_tree(root_w, max_w):
    errs = []
    def walk(w):
        if not w.get_visible() or not w.get_mapped():
            return
        a = w.get_allocation()
        if a.width < 0 or a.height < 0:
            errs.append(f"neg {{type(w).__name__}} {{a.width}}x{{a.height}}")
        if isinstance(w, Gtk.Label) and len(w.get_text().strip()) >= 4 and a.width < 24:
            errs.append(f"crushed label {{w.get_text()[:20]!r}} w={{a.width}}")
        pos = w.translate_coordinates(root_w, 0, 0)
        if pos is not None:
            rx, _ry = pos
            if rx < -1 or rx + a.width > max_w + 1:
                errs.append(f"overflow {{type(w).__name__}} rx={{rx}} w={{a.width}} max={{max_w}}")
        if isinstance(w, Gtk.Container):
            kids = [c for c in w.get_children() if c.get_visible() and c.get_mapped()]
            rects = [(c, c.get_allocation()) for c in kids]
            for i in range(len(rects)):
                c1, a1 = rects[i]
                if a1.width <= 0 or a1.height <= 0:
                    continue
                for j in range(i + 1, len(rects)):
                    c2, a2 = rects[j]
                    if a2.width <= 0 or a2.height <= 0:
                        continue
                    ix = min(a1.x + a1.width, a2.x + a2.width) - max(a1.x, a2.x)
                    iy = min(a1.y + a1.height, a2.y + a2.height) - max(a1.y, a2.y)
                    if ix > 1 and iy > 1:
                        errs.append(f"overlap in {{type(w).__name__}}: {{type(c1).__name__}} vs {{type(c2).__name__}} ({{ix}}x{{iy}})")
            for c in kids:
                walk(c)
    walk(root_w)
    return errs

def check_axes(page, tag):
    ids = list(page.suite_cards.keys())
    card_xs = {{page.suite_cards[s].translate_coordinates(page, 0, 0)[0] for s in ids}}
    card_ws = {{page.suite_cards[s].get_allocation().width for s in ids}}
    badge_xs = {{page.suite_status_badges[s].translate_coordinates(page, 0, 0)[0] for s in ids}}
    badge_ws = {{page.suite_status_badges[s].get_allocation().width for s in ids}}
    act_xs = {{page.suite_action_slots[s].translate_coordinates(page, 0, 0)[0] for s in ids}}
    act_ws = {{page.suite_action_slots[s].get_allocation().width for s in ids}}
    for name, vals in (("card_x", card_xs), ("card_w", card_ws), ("badge_x", badge_xs),
                       ("badge_w", badge_ws), ("act_x", act_xs), ("act_w", act_ws)):
        if len(vals) != 1:
            return [f"{{tag}} misaligned {{name}}={{vals}}"]
    return []

defs = software_deps.suite_definitions()
full_all = set(defs["full"]["repo"]) | set(defs["full"]["aur"])
partial = set(defs["base"]["repo"]) | set(defs["base"]["aur"])
redundant = [{{"package": "blueman", "replaced_by": "BlueZ"}}, {{"package": "pavucontrol", "replaced_by": "PipeWire"}}]

failures = []
for lang in ("zh_CN", "en_US"):
    i18n.set_language(lang)
    for label, pkgs, red in (("all_clean", full_all, []), ("all_redundant", full_all, redundant),
                             ("partial", partial, []), ("empty", set(), [])):
        for win_w, panel_w in ((640, 900), (900, 1200), (1200, 1280)):
            win = Gtk.Window()
            win.get_style_context().add_class("glass-window")
            win.get_style_context().add_class("control-center-window")
            sc = Gtk.ScrolledWindow()
            sc.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
            page = panel_packages.PackagesPage(StubPanel(panel_w))
            page.render_suites(installed_pkgs=pkgs, redundant_pkgs=red)
            sc.add(page)
            win.add(sc)
            win.set_default_size(win_w, 900)
            win.show_all()
            win.resize(win_w, 900)
            pump()
            min_w, _nat_w = page.get_preferred_width()
            tag = f"{{lang}}/{{label}}/{{win_w}}"
            if min_w > win_w:
                failures.append(f"{{tag}} min_w={{min_w}} > {{win_w}}")
            failures.extend(f"{{tag}}: {{e}}" for e in check_tree(sc, win_w)[:3])
            failures.extend(check_axes(page, tag))
            win.destroy()
            pump(8)

# Rescan idempotency, expanded homogeneous 2-col FlowBox, and live resize axis checks.
i18n.set_language("zh_CN")
win = Gtk.Window()
win.get_style_context().add_class("glass-window")
win.get_style_context().add_class("control-center-window")
sc = Gtk.ScrolledWindow()
sc.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
page = panel_packages.PackagesPage(StubPanel(1280))
page.render_suites(installed_pkgs=full_all, redundant_pkgs=[])
sc.add(page)
win.add(sc)
win.set_default_size(1200, 900)
win.show_all()
pump()

snap1 = {{s: (page.suite_cards[s].translate_coordinates(page, 0, 0), page.suite_cards[s].get_allocation().width, page.suite_cards[s].get_allocation().height) for s in page.suite_cards}}
page.render_suites(installed_pkgs=full_all, redundant_pkgs=[])
pump()
snap2 = {{s: (page.suite_cards[s].translate_coordinates(page, 0, 0), page.suite_cards[s].get_allocation().width, page.suite_cards[s].get_allocation().height) for s in page.suite_cards}}
if snap1 != snap2:
    failures.append("rescan altered suite card geometry")

page.toggle_expand_all_btn.clicked()
pump(80)
failures.extend(f"expanded/1200: {{e}}" for e in check_tree(sc, 1200)[:3])
ws = {{c.get_allocation().width for c in page._suite_pkg_flows[0].get_children()}}
hs = {{c.get_allocation().height for c in page._suite_pkg_flows[0].get_children()}}
if max(ws) - min(ws) > 1 or len(hs) != 1:
    failures.append(f"non-uniform flowbox tiles w={{ws}} h={{hs}}")

page.toggle_expand_all_btn.clicked()
for rw, exp_mode in ((640, "compact"), (900, "medium"), (1200, "wide")):
    win.resize(rw, 900)
    pump(75)
    if page._layout_mode != exp_mode:
        failures.append(f"resize {{rw}} got mode={{page._layout_mode}} expected {{exp_mode}}")
    failures.extend(f"resize/{{rw}}: {{e}}" for e in check_tree(sc, rw)[:3])
    failures.extend(check_axes(page, f"resize/{{rw}}"))

win.destroy()
if failures:
    print("\\n".join(failures[:12]))
    sys.exit(1)
"""
            res = subprocess.run(
                [sys.executable, "-B", "-c", audit_script],
                env=env,
                capture_output=True,
                text=True,
                timeout=60,
            )
            self.assertEqual(res.returncode, 0, (res.stdout + "\n" + res.stderr).strip())
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()


if __name__ == "__main__":
    unittest.main()
