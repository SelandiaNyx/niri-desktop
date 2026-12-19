# Selandia Nyx · Spatial Glass v2 & Multi-Island Frontend Architecture Design

> **Date**: 2026-12-18
> **Scope**: Full-stack visual & spatial HCI upgrade across `selandia-design`, `selandia-ipc`, `selandia-sys`, `selandia-shell`, `selandia-studio`, `selandia-ctl`, `selandia-capture`, `selandia-lock`, `selandia-greeter`, and `niri/` KDL rules.
> **Governance**: Strictly adheres to `AGENTS.md` Rules 1 (universal `x86_64` Arch Linux & any hardware/resolution), 2 (All-in-One Studio governance), and 3 (high-cohesion modularity, distributed config isolation, zero cross-blast radius).

---

## 1. Intent & Why

A monolithic edge-to-edge sidebar visually slices off the desktop edge, obscures wallpapers behind a heavy matte slab (`0.94–0.98` opacity), and double-boxes internal pods inside an outer bar. Auditing the entire frontend revealed that this is not an isolated sidebar issue—it reflects systemic optical and structural gaps across the whole stack:

1. **Compositor blur & materiality**: Frosted presets used `0.91–0.97` opacity (occluding Niri 26.04's GPU blur), and `opacity_override` silently flattened all 5 elevation archetypes.
2. **Broken elevation & border math**: Light mode collapsed `surface_card -> surface_high -> surface_highest` to `CR ~1.01:1`; dark mode pre-baked opaque `--nyx-hairline` against `surface_card`, causing borders to vanish (`CR 1.01–1.15:1`) on elevated surfaces.
3. **Missing optical depth & tactile polish**: GTK4 popovers had double borders/padding; Shell `.primary`/`.destructive`/`.active` buttons lost their accent fill on `:hover`; Studio had 95+ unstyled stock Adwaita controls (`Switch`, `Entry`, `DropDown`, `SearchEntry`, `Scrollbar`, `Separator`, `AdwToast`), compressed `.nyx-nav-title` (`12px` < `13.5px` body), `SoftTactile` violating `accent_spine_px == 0`, 3 conflicting domain viewport/margin implementations, and double-boxed chrome.
4. **Cross-surface drift**: `selandia-capture` used Cairo toy fonts (breaking CJK & ignoring `ResolvedTheme`), and `selandia-lock`/`selandia-greeter` ignored `CornerGeometry`, `font_scale`, and `ElevationTokens`.

---

## 2. True Optimal Architecture: Spatial Glass v2

### 2.1 Multi-Island Layer-Shell Engine (`Nyx Spatial Islands`)

Rather than faking gaps inside one full-edge window (which either bleeds Niri blur across transparent gaps or sacrifices compositor-native rounded blur and shadows), `NyxRailSurface` adopts a **Compositor-Native Multi-Island Architecture** (`RailStyle::FloatingIslands` default, with live 1-click toggle to `RailStyle::UnifiedSpine` in All-in-One Studio):

| Island | Wayland Namespace | Anchor (`Left` edge example) | `exclusive_zone` | Content & Elastic Behavior |
| :--- | :--- | :--- | :--- | :--- |
| **1. Navigation** | `selandia-rail` | `Left + Top` (`margin: inset, inset`) | `-1` | Brand/Omni-Ray emblem + **Fluid Morphing Workspace Strip** (active workspace expands into concentric accent pill + 2D column pips; occupied = subtle numbered pill; empty = minimalist micro-dot expanding on hover). |
| **2. App Dock** | `selandia-rail-apps` | `Left + Top` (`margin: inset, inset + nav_h + gap`) | `-1` | Live running apps dock. **Elastic 0px collapse**: unmapped completely when 0 windows exist. Dynamically caps visible app icons from `gdk4::Monitor::geometry()` so it never collides with the Center Island on 720p–4K screens. |
| **3. Temporal Pulse** | `selandia-rail-center` | `Left` ONLY (`margin: inset`) | **Auto (`rail_w + inset`)** | Owns the **single authoritative exclusive zone** for all islands. Houses refined stacked/inline tabular Clock + **Elastic Live Pulse** (MPRIS playback indicator, pulsing crimson recording pill, active perf/stay-awake indicator; 0 extra px when idle). |
| **4. Telemetry & Tray** | `selandia-rail-telemetry` | `Left + Bottom` (`margin: inset, inset + end_h + gap`) | `-1` | 4 **Cairo Micro-Meter** cells (`CPU`/`GPU`/`MEM`/`NET`, each with a crisp 2px threshold load bar underneath) + SNI System Tray (zero nested pod double-boxing). Optional toggle / auto-compact on ultra-short screens. |
| **5. System Controls** | `selandia-rail-end` | `Left + Bottom` (`margin: inset, inset`) | `-1` | Single frosted capsule: Volume (clamped discrete wheel scroll), Network, Bluetooth, glanceable Wireless Battery pill, Perf Mode, Notification Bell + unread pill -> micro-divider -> AI, Quick Deck, Power. |

**Key Guarantees**:
- **Exact alignment & zero 4× exclusive zone**: `center` is anchored to 1 edge (`auto_exclusive_zone_enable()` reserves `rail_w + inset`), while the 4 sibling islands use `exclusive_zone = -1` and `margin = inset`, aligning pixel-for-pixel along the exact same axis.
- **Zero-jitter reactive offset sync**: Initial offsets computed synchronously via `gtk4::Widget::measure()`, then kept exact via `GdkSurface::connect_layout` on `start` and `end` islands whenever workspaces or controls resize.
- **4-Way Edge Parity**: Automatically flips anchors, margins, orientations, and offsets cleanly across `Left`, `Right`, `Top`, and `Bottom`.
- **Niri 26.04 Optical Rules**: `layer-rule { match namespace="^selandia-rail(-[a-z]+)?$"; ... popups { ... }; }` delivers pixel-exact per-island rounded blur, hardware ambient shadow, and blurred right-click popovers—with 100% raw, click-through wallpaper everywhere between islands.
- **Zero widget duplication**: Switching `FloatingIslands <-> UnifiedSpine` reparents the 5 cohesive island containers cleanly between the 5 island windows and `start_window`'s `GtkCenterBox`.

### 2.2 Optical Materiality & Design System (`selandia-design`)

- **Calibrated Liquid Glass opacities**: Frosted presets (`0.76–0.84` islands/decks, `0.90–0.92` Studio) reveal Niri's GPU blur clearly while preserving `>= 7.0:1` WCAG AAA ink contrast; opaque presets (`editorial_monograph`, `obsidian_hud`, etc.) remain solid (`0.95–1.0`). Switching presets clears stale `opacity_override`.
- **Fixed Light-mode elevation ladder**: Deepens Light `sunken`/`background`/`low` slightly so `sunken < bg < low < card < high < highest` retains strict ascending luminance (`CR >= 1.04–1.08` per visible tier) AND `>= 7.0:1` WCAG AAA ink.
- **Alpha-aware optical borders & Liquid Glass sheen**: Adds `--nyx-border-subtle`, `--nyx-border-strong`, `--nyx-specular-top`, `--nyx-specular-bottom`, `--nyx-glass-sheen`, and `--nyx-island-bg` so borders stay crisp on all 6 elevation levels and glass islands exhibit top-edge specular light + bottom lip depth.
- **Concentric radius math**: $R_{\text{inner}} = \max(2, R_{\text{outer}} - p)$ applied consistently to floating islands, Studio subtab bars, cards, and active pills; `SoftTactile` honors `accent_spine_px == 0` in both Shell and Studio; `TechnicalChamfer` gains distinct high-precision HUD framing.
- **Complete GTK 4.24.2 zero-warning CSS**: Fixes primary/destructive/active `:hover` regressions, fixes popover double-border/double-padding, polishes tooltips, adds snappy `cubic-bezier(0.22, 1, 0.36, 1)` press/hover transitions & `@keyframes` pulse (fully disabled under `reduced_motion`), fixes `.nyx-nav-title` size (`1.0×` base), and styles every stock GTK4 widget (`switch`, `entry`, `searchentry`, `spinbutton`, `dropdown`, `checkbutton`, `scrollbar`, `separator`, `toast`).

### 2.3 Desktop Overlays (`selandia-shell`)

- **Monitor-proportional Omni-Ray**: Replaces hardcoded `176px` top margin with dynamic `clamp(monitor_h * 0.14, 72, 180)`.
- **Harmonized flyout spacing**: Aligns `Quick Deck`, `Notifications`, and `AI Drawer` margins (`12px`) with floating island geometry; upgrades `Quick Deck` Cairo waveforms with soft gradient area fill; upgrades `Toast` and `Micro-OSD` to full Liquid Glass optical parity.

### 2.4 All-in-One Studio (`selandia-studio`)

- **Clean single-line Navigation Rail + unified chrome**: Removes redundant double-branding box and cramped 2-line rail subtitles (moving descriptions to tooltips/hero), eliminating rail overflow at `760px`.
- **Unified domain viewport helper**: Consolidates 3 conflicting domain margin/clamp layouts into one canonical `build_subtab_scroller()` in `domains/mod.rs` (fixing Domain 8 double-clamp, Domain 7 `4px` drift, and `6px` right-edge misalignment).
- **Subtab & Home polish**: Concentric subtab bar honoring `reduced_motion`, restrained elevated active subtab pill, zero pill-inside-pill chrome on Home, tabular live stat typography, keyboard-accessible hover/focus on autofix banners, reusable `build_empty_state` / `build_loading_row` (`gtk4::Spinner`), and animated `Ctrl+K` overlay with explicit empty state.
- **Rail Style governance**: Adds live `RailStyle` (`多段悬浮岛` / `经典连续侧栏`) and `独立遥测岛` toggles in Domain 1 (`Appearance -> Layout`).

### 2.5 Cross-Surface Visual Parity (`selandia-capture`, `selandia-lock`, `selandia-greeter`)

- **`selandia-capture`**: Replaces Cairo toy font calls with real PangoCairo using `ResolvedTheme` UI/CJK/Mono families + `"tnum"`, honors `CornerProfile` handles & `theme.mode` scrims & `elevation`, adds pointer cursors and specular toolbar styling, fixes hardcoded English OCR/swatch strings in `zh_CN`.
- **`selandia-lock` & `selandia-greeter`**: Aligns corner radii to `CornerGeometry`, respects `font_scale` & `elevation`, adds specular rims to selector/status/power pills, fixes Light-mode text drop shadow polarity, and uses `Rgb::enforce_contrast`.

---

## 3. Verification Gates

All changes must pass with zero regressions:
1. `cargo test --workspace` (including 108-state WCAG AAA + GTK 4.24.2 CSS zero-warning tests, 144-state Studio blacklist + live CSS tests, 36-state `niri validate`, single-language copy audits across all Shell surfaces + Studio + Lock + Greeter + Capture).
2. `niri validate -c niri/config.kdl` and `niri validate -c niri/preview.kdl`.
3. `selandia-shell --self-test`, `selandia-studio --self-test`, `selandia-lock --self-test`, `selandia-capture --self-test`.
4. Full repository gate `./check.sh` and synced living documentation (`docs/ARCHITECTURE.md`, `docs/FILE_MAP.md`, `HANDOVER.md`).
