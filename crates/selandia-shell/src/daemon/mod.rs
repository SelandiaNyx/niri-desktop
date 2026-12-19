//! Modular single-process GTK4 (`com.selandianyx.Shell`) + Tokio daemon coordinator facade.
//!
//! Decomposed into six cohesive submodules under `crates/selandia-shell/src/daemon/`:
//! - `surfaces_lifecycle`: Layer-shell surface presentation/retirement, `KeyboardMode` coalescing,
//!   deferred offscreen unmaps & `wl_region` click-through masks, sibling overlay mutual exclusion,
//!   Studio Niri-aware `Mod+I` lifecycle, monitor hotplug reflow, compositor blur, and UI flush.
//! - `theme_engine`: Bounded LRU `GtkCssProvider` cache, live theme/eye-care/corner/edge/locale
//!   hot-swaps, `appearance.json`/`language.json` persistence, and 16ms deferred CSS cascade.
//! - `domain_pipelines`: Clipboard WAL ingestion & app launch, SwayNC notification rule evaluation,
//!   mixed-media wallpaper transitions, screen recording/OCR capture feedback, and AI streaming.
//! - `ui_events`: GTK4 main-loop `UiEvent` dispatcher for hardware/compositor controls, SNI tray,
//!   Polkit/Power actions, and incoming backend telemetry/Niri snapshot synchronization.
//! - `ipc_dispatch`: Unix socket `DaemonRequest` -> `DaemonResponse` RPC handler and real GTK4
//!   `MonkeyProbe` diagnostics/stress executor.
//! - `runtime`: Startup EGL/GSK prewarm pipeline, `--self-test`, `--render-showcase`, and the
//!   production `run_shell_daemon` Tokio + GTK4 event loop with graceful `SIGTERM`/`SIGINT` exit.
//!
//! This `mod.rs` owns ONLY `ShellCoordinator` struct definition, surface construction (`build`),
//! open-state predicates, introspection/monkey reporting helpers, and backward-compatible `pub use`
//! re-exports so `lib.rs`, `main.rs`, and `tests/daemon_ipc_and_monkey.rs` need zero changes.
//!
//! ## Concurrency & Lock Invariants
//! - `ShellCoordinator` lives strictly inside `Rc<RefCell<Self>>` on the GTK4 main thread; Tokio
//!   worker threads never touch GTK widgets and communicate only over unbounded `mpsc` channels.
//! - Mutating methods called from GLib idle/timeout callbacks must drop `RefCell` borrows before
//!   re-entering `ShellCoordinator` or scheduling sibling main-loop callbacks.

mod domain_pipelines;
mod ipc_dispatch;
mod runtime;
mod surfaces_lifecycle;
mod theme_engine;
mod ui_events;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use gtk4_layer_shell::KeyboardMode;
use selandia_design::{ColorMode, all_presets, generate_shell_gtk4_css};
use selandia_ipc::{DaemonEvent, MonkeyProbeReport};
use selandia_sys::{BrightnessBackend, ProcessHealth};
use tokio::sync::{broadcast, mpsc};

use crate::backend::BackendHandle;
use crate::state::{BackendCommand, ShellModel, UiEvent};
use crate::surfaces::ai_drawer::AiDrawerSurface;
use crate::surfaces::count_real_widgets;
use crate::surfaces::notifications::NotificationDrawerSurface;
use crate::surfaces::omniray::OmniRaySurface;
use crate::surfaces::osd::MicroOsdSurface;
use crate::surfaces::polkit::PolkitDialogSurface;
use crate::surfaces::power::PowerOverlaySurface;
use crate::surfaces::quick_deck::QuickDeckSurface;
use crate::surfaces::rail::NyxRailSurface;
use crate::surfaces::toast::ToastOverlaySurface;
use crate::surfaces::wallpaper::WallpaperSurface;
use crate::wayland_bridge::WaylandBlurManager;

pub use runtime::{run_render_showcase, run_self_test, run_shell_daemon};
pub use theme_engine::{CssCacheKey, ThemeUpdateParams};

pub(super) const MAX_ARCHIVED_NOTIFICATIONS: usize = 200;
pub(super) const STUDIO_APP_ID: &str = "com.selandianyx.Studio";

/// Complete live GTK4 surface suite + runtime state owned on the main thread.
pub struct ShellCoordinator {
    pub model: ShellModel,
    pub css_provider: gtk4::CssProvider,
    pub applied_display_css_provider: gtk4::CssProvider,
    pub css_cache: HashMap<CssCacheKey, gtk4::CssProvider>,
    pub dynamic_css_order: VecDeque<CssCacheKey>,
    pub css_errors: Rc<RefCell<Vec<String>>>,
    pub last_theme_css_swap: Option<Instant>,
    pub css_apply_timer: Option<glib::SourceId>,
    pub blur_mgr: Option<WaylandBlurManager>,
    pub backend: BackendHandle,
    pub event_tx: broadcast::Sender<DaemonEvent>,
    pub open_interactive: BTreeSet<String>,
    pub studio_logical_open: bool,
    pub studio_seen_on_niri: bool,
    pub deck_telemetry_timer: Option<glib::SourceId>,
    pub last_deck_hw_sample: Option<Instant>,
    pub last_wireless_refresh: Option<Instant>,
    pub last_surface_transition: Option<Instant>,
    pub surface_burst_active: bool,
    pub surface_unmap_seq: HashMap<&'static str, u64>,
    pub pending_unmaps: HashMap<&'static str, u64>,
    pub input_region_cleared: BTreeSet<&'static str>,
    pub pending_kb_modes: HashMap<&'static str, (gtk4::ApplicationWindow, KeyboardMode)>,
    pub kb_flush_scheduled: bool,
    pub notif_drawer_dirty: bool,
    pub ai_drawer_dirty: bool,
    pub omniray_clip_dirty: bool,
    pub rail_tray_dirty: bool,
    pub quick_deck_dirty: bool,
    pub omniray_locale_dirty: bool,
    pub power_locale_dirty: bool,
    pub polkit_locale_dirty: bool,
    pub quick_deck_anchor_dirty: bool,
    pub notif_anchor_dirty: bool,
    pub ai_anchor_dirty: bool,
    pub procedural_wallpaper_dirty: bool,
    pub wallpaper_external_active: bool,
    pub idle_theme_trim_scheduled: bool,
    pub ui_flush_scheduled: bool,
    pub next_ai_request_id: u64,
    pub active_ai_request_id: Option<u64>,

    // Real GTK4 Spatial Surfaces
    pub wallpaper: WallpaperSurface,
    pub rail: NyxRailSurface,
    pub quick_deck: QuickDeckSurface,
    pub omniray: OmniRaySurface,
    pub notif_drawer: NotificationDrawerSurface,
    pub ai_drawer: AiDrawerSurface,
    pub toast: ToastOverlaySurface,
    pub osd: MicroOsdSurface,
    pub power: PowerOverlaySurface,
    pub polkit: PolkitDialogSurface,
}

impl ShellCoordinator {
    /// Construct all 10 spatial surfaces, pre-warm theme CSS providers, and wire GTK4 timers/signals.
    pub fn build(
        app: &gtk4::Application,
        mut model: ShellModel,
        backend: BackendHandle,
        ui_tx: mpsc::UnboundedSender<UiEvent>,
        event_tx: broadcast::Sender<DaemonEvent>,
    ) -> Rc<RefCell<Self>> {
        model.brightness_available =
            !matches!(backend.brightness.backend(), BrightnessBackend::Unavailable);
        if model.brightness_available {
            model.snapshot.brightness_percent = backend.brightness.get_percent();
        }
        let css_errors: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let mut css_cache: HashMap<CssCacheKey, gtk4::CssProvider> =
            HashMap::with_capacity(all_presets().len() * 2);

        for preset in all_presets() {
            for dark in [true, false] {
                let mode = if dark {
                    ColorMode::Dark
                } else {
                    ColorMode::Light
                };
                let resolved =
                    preset.resolve(mode, model.theme.eye_care, model.theme.reduced_motion);
                let sheet = generate_shell_gtk4_css(&resolved);
                let prov = gtk4::CssProvider::new();
                let errs_clone = Rc::clone(&css_errors);
                let pid = preset.id.to_string();
                let eye = model.theme.eye_care;
                let rm = model.theme.reduced_motion;
                prov.connect_parsing_error(move |_, section, err| {
                    errs_clone.borrow_mut().push(format!(
                        "CSS parse error in {pid} (dark={dark}, eye={eye:?}, reduced={rm}) lines {}..{}: {}",
                        section.start_location().lines() + 1,
                        section.end_location().lines() + 1,
                        err
                    ));
                });
                prov.load_from_string(&sheet);
                css_cache.insert(CssCacheKey::from_theme(&resolved), prov);
            }
        }

        let active_key = CssCacheKey::from_theme(&model.theme);
        let css_provider = css_cache.get(&active_key).cloned().unwrap_or_else(|| {
            let prov = gtk4::CssProvider::new();
            let errs_clone = Rc::clone(&css_errors);
            prov.connect_parsing_error(move |_, section, err| {
                errs_clone.borrow_mut().push(format!(
                    "CSS parse error lines {}..{}: {}",
                    section.start_location().lines() + 1,
                    section.end_location().lines() + 1,
                    err
                ));
            });
            prov.load_from_string(&generate_shell_gtk4_css(&model.theme));
            css_cache.insert(active_key, prov.clone());
            prov
        });

        if let Some(display) = gdk4::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &css_provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }

        let blur_mgr = WaylandBlurManager::try_from_default_display();
        let loc = model.locale();

        let wallpaper = WallpaperSurface::new(app, &model);
        let rail = NyxRailSurface::new(app, &model, ui_tx.clone());
        let quick_deck = QuickDeckSurface::new(app, &model, ui_tx.clone());
        let omniray = OmniRaySurface::new(app, &model, ui_tx.clone());
        let notif_drawer = NotificationDrawerSurface::new(app, &model, ui_tx.clone());
        let ai_drawer = AiDrawerSurface::new(app, &model, ui_tx.clone());
        let toast = ToastOverlaySurface::new(app, model.ephemeral, loc, ui_tx.clone());
        let osd = MicroOsdSurface::new(app, model.ephemeral, loc, ui_tx.clone());
        toast.set_reduced_motion(model.theme.reduced_motion);
        osd.set_reduced_motion(model.theme.reduced_motion);
        let power = PowerOverlaySurface::new(app, &model, ui_tx.clone());
        let polkit = PolkitDialogSurface::new(app, &model, ui_tx);

        omniray.refresh_results(&model);
        for win in [
            &quick_deck.window,
            &omniray.window,
            &notif_drawer.window,
            &ai_drawer.window,
            &toast.window,
            &osd.window,
            &power.window,
            &polkit.window,
        ] {
            WidgetExt::realize(win);
        }

        wallpaper.window.set_visible(true);
        rail.set_rail_visible(model.snapshot.rail_visible);

        let applied_display_css_provider = css_provider.clone();
        let mut coord = ShellCoordinator {
            model,
            css_provider,
            applied_display_css_provider,
            css_cache,
            dynamic_css_order: VecDeque::with_capacity(
                theme_engine::MAX_DYNAMIC_CSS_CACHE_ENTRIES + 1,
            ),
            css_errors,
            last_theme_css_swap: None,
            css_apply_timer: None,
            blur_mgr,
            backend,
            event_tx,
            open_interactive: BTreeSet::new(),
            studio_logical_open: false,
            studio_seen_on_niri: false,
            deck_telemetry_timer: None,
            last_deck_hw_sample: None,
            last_wireless_refresh: None,
            last_surface_transition: None,
            surface_burst_active: false,
            surface_unmap_seq: HashMap::with_capacity(10),
            pending_unmaps: HashMap::with_capacity(10),
            input_region_cleared: BTreeSet::new(),
            pending_kb_modes: HashMap::with_capacity(8),
            kb_flush_scheduled: false,
            notif_drawer_dirty: false,
            ai_drawer_dirty: true,
            omniray_clip_dirty: false,
            rail_tray_dirty: false,
            quick_deck_dirty: false,
            omniray_locale_dirty: false,
            power_locale_dirty: false,
            polkit_locale_dirty: false,
            quick_deck_anchor_dirty: false,
            notif_anchor_dirty: false,
            ai_anchor_dirty: false,
            procedural_wallpaper_dirty: false,
            wallpaper_external_active: false,
            idle_theme_trim_scheduled: false,
            ui_flush_scheduled: false,
            next_ai_request_id: 1,
            active_ai_request_id: None,
            wallpaper,
            rail,
            quick_deck,
            omniray,
            notif_drawer,
            ai_drawer,
            toast,
            osd,
            power,
            polkit,
        };
        coord.drain_css_errors();
        coord.sync_compositor_blur_all();

        let rc = Rc::new(RefCell::new(coord));

        {
            let weak_coord = Rc::downgrade(&rc);
            rc.borrow().omniray.connect_query_changed(move || {
                if let Some(strong) = weak_coord.upgrade() {
                    let guard = strong.borrow();
                    guard.omniray.refresh_results(&guard.model);
                }
            });
        }

        {
            let weak_coord = Rc::downgrade(&rc);
            glib::timeout_add_seconds_local(15, move || {
                let Some(strong) = weak_coord.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                strong.borrow().rail.refresh_clock();
                glib::ControlFlow::Continue
            });
        }

        if !rc.borrow().model.ephemeral {
            // Sync GTK/Portal/Browser/Neovim/Yazi themes with persisted `appearance.json` on boot.
            let boot_theme = rc.borrow().model.theme.clone();
            rc.borrow()
                .backend
                .send(BackendCommand::WriteCrossAppTheme(Box::new(boot_theme)));
            if rc.borrow().is_rail_open() && rc.borrow().model.snapshot.rail_show_telemetry {
                rc.borrow().backend.send(BackendCommand::SampleHardwareOnce);
                Self::sync_deck_telemetry_timer(&rc, true);
            }
        }

        if let Some(display) = gdk4::Display::default() {
            let weak_mon = Rc::downgrade(&rc);
            display.monitors().connect_items_changed(move |_, _, _, _| {
                if let Some(strong) = weak_mon.upgrade() {
                    strong.borrow_mut().handle_monitors_changed();
                }
            });
        }

        rc
    }

    pub(super) fn drain_css_errors(&mut self) {
        let mut errs = self.css_errors.borrow_mut();
        if !errs.is_empty() {
            self.model.gtk_warnings.extend(errs.drain(..));
        }
    }

    #[inline]
    pub fn is_rail_open(&self) -> bool {
        self.model.snapshot.rail_visible
    }

    #[inline]
    pub fn is_quick_deck_open(&self) -> bool {
        self.open_interactive.contains("selandia-deck")
    }

    #[inline]
    pub fn is_omniray_open(&self) -> bool {
        self.open_interactive.contains("selandia-omniray")
    }

    #[inline]
    pub fn is_notif_drawer_open(&self) -> bool {
        self.open_interactive.contains("selandia-notifications")
    }

    #[inline]
    pub fn is_ai_drawer_open(&self) -> bool {
        self.open_interactive.contains("selandia-ai")
    }

    #[inline]
    pub fn is_power_open(&self) -> bool {
        self.open_interactive.contains("selandia-power")
    }

    #[inline]
    pub fn is_polkit_open(&self) -> bool {
        self.open_interactive.contains("selandia-polkit") && self.polkit.is_open()
    }

    pub(super) fn is_surface_key_open(&self, key: &str) -> bool {
        match key {
            "selandia-rail"
            | "selandia-rail-apps"
            | "selandia-rail-center"
            | "selandia-rail-telemetry"
            | "selandia-rail-end" => self.is_rail_open() && self.rail.island_should_be_visible(key),
            "selandia-deck" => self.is_quick_deck_open(),
            "selandia-omniray" => self.is_omniray_open(),
            "selandia-notifications" => self.is_notif_drawer_open(),
            "selandia-ai" => self.is_ai_drawer_open(),
            "selandia-power" => self.is_power_open(),
            "selandia-polkit" => self.is_polkit_open(),
            _ => false,
        }
    }

    pub(super) fn maybe_refresh_wireless_batteries(&mut self, min_interval: Duration) {
        if !self.model.ephemeral
            && self
                .last_wireless_refresh
                .is_none_or(|t| t.elapsed() >= min_interval)
        {
            self.last_wireless_refresh = Some(Instant::now());
            self.backend.send(BackendCommand::RefreshWirelessBatteries);
        }
    }

    pub(super) fn sync_snapshot_surfaces(&mut self) {
        self.model.refresh_uptime();
        self.model.snapshot.open_surfaces = self.open_interactive.iter().cloned().collect();
    }

    /// Return namespaces of all currently mapped/open spatial surfaces (including all 5 floating rail islands).
    pub fn mapped_surface_namespaces(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.open_interactive.len() + 7);
        if self.is_rail_open() {
            for (key, _win) in self.rail.keyed_windows() {
                if self.rail.island_should_be_visible(key) {
                    out.push(key.to_string());
                }
            }
        }
        out.extend(self.open_interactive.iter().cloned());
        if self.osd.is_active() {
            out.push("selandia-osd".to_string());
        }
        if self.toast.is_active() {
            out.push("selandia-toast".to_string());
        }
        out
    }

    /// Count active GTK4 widgets across currently open/mapped spatial surfaces.
    pub fn mapped_widget_count(&self) -> u32 {
        let mut total = 0u32;
        if self.is_rail_open() {
            total = total.saturating_add(self.rail.widget_count());
        }
        if self.is_quick_deck_open() {
            total = total.saturating_add(count_real_widgets(&self.quick_deck.window));
        }
        if self.is_omniray_open() {
            total = total.saturating_add(count_real_widgets(&self.omniray.window));
        }
        if self.is_notif_drawer_open() {
            total = total.saturating_add(count_real_widgets(&self.notif_drawer.window));
        }
        if self.is_ai_drawer_open() {
            total = total.saturating_add(count_real_widgets(&self.ai_drawer.window));
        }
        if self.is_power_open() {
            total = total.saturating_add(count_real_widgets(&self.power.window));
        }
        if self.is_polkit_open() {
            total = total.saturating_add(count_real_widgets(&self.polkit.window));
        }
        if self.osd.is_active() {
            total = total.saturating_add(count_real_widgets(&self.osd.window));
        }
        if self.toast.is_active() {
            total = total.saturating_add(count_real_widgets(&self.toast.window));
        }
        if self.studio_logical_open {
            total = total.saturating_add(64);
        }
        total
    }

    /// Assemble a live `MonkeyProbeReport` combining `/proc/self` health, widget tree counts,
    /// and any collected GTK CSS warnings.
    pub fn build_monkey_report(&mut self, dispatch_latency_us: u64) -> MonkeyProbeReport {
        self.drain_css_errors();
        let health = ProcessHealth::sample_self().unwrap_or(ProcessHealth {
            pid: std::process::id(),
            rss_kib: 0,
            threads: 1,
            open_fds: 0,
        });
        MonkeyProbeReport {
            ok: self.model.gtk_warnings.is_empty(),
            rss_kib: health.rss_kib,
            open_fds: health.open_fds,
            mapped_surfaces: self.mapped_surface_namespaces(),
            widget_count: self.mapped_widget_count(),
            last_dispatch_latency_us: dispatch_latency_us,
            dropped_frames: 0,
            warnings: self.model.gtk_warnings.clone(),
        }
    }
}
