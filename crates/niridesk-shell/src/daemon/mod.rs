//! Modular single-process GTK4 (`org.niridesk.Shell`) + Tokio daemon coordinator facade.
//!
//! Decomposed into six cohesive submodules under `crates/niridesk-shell/src/daemon/`:
//! - `surfaces_lifecycle`: Layer-shell surface presentation/retirement, `KeyboardMode` coalescing,
//!   deferred offscreen unmaps & `wl_region` click-through masks, sibling overlay mutual exclusion,
//!   Studio Niri-aware `Mod+I` lifecycle, monitor hotplug reflow, compositor blur, and UI flush.
//! - `reclaim_budget`: Coalesced `LOW`-priority `malloc_trim(0)` and staggered island reclaim delays.
//! - `theme_engine`: Bounded LRU `GtkCssProvider` cache, live theme/eye-care/corner/edge/locale
//!   hot-swaps, `appearance.json`/`language.json` persistence, and two-phase `LOW`-priority CSS cascade.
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
mod gtk_log_guard;
mod ipc_dispatch;
mod passkey_events;
mod reclaim_budget;
mod runtime;
mod stage_rail_bridge;
mod surfaces_lifecycle;
mod theme_engine;
mod ui_events;

pub(crate) use reclaim_budget::{
    cancel_and_flush_allocator_trim, island_reclaim_delay_ms, schedule_coalesced_allocator_trim,
    trim_allocator_memory,
};
pub(crate) use stage_rail_bridge::match_desktop_app_for_stage;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use gtk4_layer_shell::KeyboardMode;
use niridesk_design::{
    ColorFieldDamper, ColorFieldDampingConfig, StageUiResidencePolicy, generate_shell_gtk4_css,
};
use niridesk_ipc::{DaemonEvent, MonkeyProbeReport};
use niridesk_sys::{BrightnessBackend, ProcessHealth};
use tokio::sync::{broadcast, mpsc};

use crate::backend::BackendHandle;
use crate::state::{BackendCommand, ShellModel, UiEvent};
use crate::surfaces::ai_drawer::AiDrawerSurface;
use crate::surfaces::count_real_widgets;
use crate::surfaces::dynamic_island::{DynamicIslandSurface, IslandOpenTrigger};
use crate::surfaces::notifications::NotificationDrawerSurface;
use crate::surfaces::omniray::OmniRaySurface;
use crate::surfaces::osd::MicroOsdSurface;
use crate::surfaces::passkey::PasskeyPromptSurface;
use crate::surfaces::polkit::PolkitDialogSurface;
use crate::surfaces::power::PowerOverlaySurface;
use crate::surfaces::quick_deck::QuickDeckSurface;
use crate::surfaces::rail::SpatialRailSurface;
use crate::surfaces::rail::tooltip_pill::RailTooltipSurface;
use crate::surfaces::toast::ToastOverlaySurface;
use crate::surfaces::wallpaper::WallpaperSurface;
use crate::wayland_bridge::WaylandBlurManager;

pub use runtime::{run_render_showcase, run_self_test, run_shell_daemon};
pub use theme_engine::{CssCacheKey, ThemeUpdateParams};

pub(super) const MAX_ARCHIVED_NOTIFICATIONS: usize = niridesk_sys::MAX_NOTIFICATION_ENTRIES;
pub(super) const STUDIO_APP_ID: &str = "org.niridesk.Studio";

/// Complete live GTK4 surface suite + runtime state owned on the main thread.
pub struct ShellCoordinator {
    pub model: ShellModel,
    pub css_provider: gtk4::CssProvider,
    pub applied_display_css_provider: gtk4::CssProvider,
    /// Ephemeral high-priority CSS overlay boosting glass scrim opacity over extreme wallpaper edges
    /// without mutating `model.theme.opacity_override` or persisting into `appearance.json`.
    pub adaptive_scrim_provider: gtk4::CssProvider,
    pub last_applied_scrim_key: Option<(u32, bool, u32)>,
    pub css_cache: HashMap<CssCacheKey, gtk4::CssProvider>,
    pub dynamic_css_order: VecDeque<CssCacheKey>,
    pub css_errors: Rc<RefCell<Vec<String>>>,
    pub last_theme_css_swap: Option<Instant>,
    pub css_apply_timer: Option<glib::SourceId>,
    pub blur_mgr: Option<WaylandBlurManager>,
    pub backend: BackendHandle,
    pub ui_tx: mpsc::UnboundedSender<UiEvent>,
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
    pub dynamic_island_dirty: bool,
    pub omniray_locale_dirty: bool,
    pub power_locale_dirty: bool,
    pub polkit_locale_dirty: bool,
    pub passkey_locale_dirty: bool,
    pub quick_deck_anchor_dirty: bool,
    pub dynamic_island_anchor_dirty: bool,
    pub notif_anchor_dirty: bool,
    pub ai_anchor_dirty: bool,
    pub island_open_trigger: Option<IslandOpenTrigger>,
    pub island_opened_at: Option<Instant>,
    pub island_rail_hovered: bool,
    pub island_hover_open_timer: Option<glib::SourceId>,
    pub island_hover_close_timer: Option<glib::SourceId>,
    pub island_rail_progress_timer: Option<glib::SourceId>,
    pub procedural_wallpaper_dirty: bool,
    pub wallpaper_external_active: bool,
    /// Monotonic generation guard for background static wallpaper color extraction (prevents stale
    /// worker results from overwriting newer wallpaper selections during rapid switching).
    pub wallpaper_color_gen: u64,
    /// Exact wallpaper file path expected by `wallpaper_color_gen`.
    pub expected_wallpaper_color_path: Option<String>,
    /// Temporal OKLCH geodesic damper suppressing micro-flicker & hue jitter across wallpaper frames.
    pub color_damper: ColorFieldDamper,
    /// Latest normalized 4-edge p95 relative luminance (`[top, bottom, left, right]`) from wallpaper.
    pub last_edge_luma_p95: Option<[f32; 4]>,
    /// Timestamp of the previous `ColorFieldDamper::step` call (used to compute clamped `dt_secs`).
    pub last_damper_step: Option<Instant>,
    pub idle_theme_trim_scheduled: bool,
    pub ui_flush_scheduled: bool,
    pub next_ai_request_id: u64,
    pub active_ai_request_id: Option<u64>,
    /// `true` while `niridesk-stage --role full` owns the optical Spatial Rail (GTK4 rail suspended).
    pub stage_rail_active: bool,
    pub stage_osd_disabled: bool,
    pub stage_tooltip_disabled: bool,
    pub stage_rail_dirty: bool,
    pub last_stage_rail_state: Option<niridesk_ipc::stage::StageRailState>,
    pub last_stage_tray_anchor: Option<(i32, i32)>,
    pub residence_policy: StageUiResidencePolicy,
    pub eco_idle_trim_timer: Option<glib::SourceId>,
    _focus_timer_stage_sub: Option<crate::surfaces::quick_deck::focus_timer::RailBadgeCallback>,

    // Real GTK4 Spatial Surfaces
    pub wallpaper: WallpaperSurface,
    pub rail: SpatialRailSurface,
    pub rail_tooltip: RailTooltipSurface,
    pub quick_deck: QuickDeckSurface,
    pub dynamic_island: DynamicIslandSurface,
    pub omniray: OmniRaySurface,
    pub notif_drawer: NotificationDrawerSurface,
    pub ai_drawer: AiDrawerSurface,
    pub toast: ToastOverlaySurface,
    pub osd: MicroOsdSurface,
    pub power: PowerOverlaySurface,
    pub polkit: PolkitDialogSurface,
    pub passkey: PasskeyPromptSurface,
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
            HashMap::with_capacity(theme_engine::MAX_DYNAMIC_CSS_CACHE_ENTRIES + 1);
        let mut dynamic_css_order: VecDeque<CssCacheKey> =
            VecDeque::with_capacity(theme_engine::MAX_DYNAMIC_CSS_CACHE_ENTRIES + 1);

        let active_key = CssCacheKey::from_theme(&model.theme);
        let css_provider = {
            let prov = gtk4::CssProvider::new();
            let errs_clone = Rc::clone(&css_errors);
            let pid = model.theme.preset_id.clone();
            let dark = model.theme.mode.is_dark();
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
            prov.load_from_string(&generate_shell_gtk4_css(&model.theme));
            css_cache.insert(active_key.clone(), prov.clone());
            dynamic_css_order.push_back(active_key);
            prov
        };

        let adaptive_scrim_provider = {
            let prov = gtk4::CssProvider::new();
            let errs_clone = Rc::clone(&css_errors);
            prov.connect_parsing_error(move |_, section, err| {
                errs_clone.borrow_mut().push(format!(
                    "CSS parse error in adaptive_scrim lines {}..{}: {}",
                    section.start_location().lines() + 1,
                    section.end_location().lines() + 1,
                    err
                ));
            });
            prov
        };

        if let Some(display) = gdk4::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &css_provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
            gtk4::style_context_add_provider_for_display(
                &display,
                &adaptive_scrim_provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
            );
        }

        let blur_mgr = WaylandBlurManager::try_from_default_display();
        let loc = model.locale();

        let wallpaper = WallpaperSurface::new(app, &model);
        let rail = SpatialRailSurface::new(app, &model, ui_tx.clone());
        let rail_tooltip = RailTooltipSurface::new(app, ui_tx.clone());
        let quick_deck = QuickDeckSurface::new(app, &model, ui_tx.clone());
        let dynamic_island = DynamicIslandSurface::new(app, &model, ui_tx.clone());
        let omniray = OmniRaySurface::new(app, &model, ui_tx.clone());
        let notif_drawer = NotificationDrawerSurface::new(app, &model, ui_tx.clone());
        let ai_drawer = AiDrawerSurface::new(app, &model, ui_tx.clone());
        let toast = ToastOverlaySurface::new(app, model.ephemeral, loc, ui_tx.clone());
        let osd = MicroOsdSurface::new(app, model.ephemeral, loc, ui_tx.clone());
        toast.set_reduced_motion(model.theme.reduced_motion);
        osd.set_reduced_motion(model.theme.reduced_motion);
        let power = PowerOverlaySurface::new(app, &model, ui_tx.clone());
        let polkit = PolkitDialogSurface::new(app, &model, ui_tx.clone());
        let passkey = PasskeyPromptSurface::new(app, &model, ui_tx.clone());

        wallpaper.window.set_visible(true);
        rail.set_rail_visible(model.snapshot.rail_visible);

        let applied_display_css_provider = css_provider.clone();
        let initial_residence = StageUiResidencePolicy::from_slug(
            &model.user_state.appearance.stage_ui_residence,
        )
        .unwrap_or_default();
        let mut coord = ShellCoordinator {
            model,
            css_provider,
            applied_display_css_provider,
            adaptive_scrim_provider,
            last_applied_scrim_key: None,
            css_cache,
            dynamic_css_order,
            css_errors,
            last_theme_css_swap: None,
            css_apply_timer: None,
            blur_mgr,
            backend,
            ui_tx: ui_tx.clone(),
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
            dynamic_island_dirty: false,
            omniray_locale_dirty: false,
            power_locale_dirty: false,
            polkit_locale_dirty: false,
            passkey_locale_dirty: false,
            quick_deck_anchor_dirty: false,
            dynamic_island_anchor_dirty: false,
            notif_anchor_dirty: false,
            ai_anchor_dirty: false,
            island_open_trigger: None,
            island_opened_at: None,
            island_rail_hovered: false,
            island_hover_open_timer: None,
            island_hover_close_timer: None,
            island_rail_progress_timer: None,
            procedural_wallpaper_dirty: false,
            wallpaper_external_active: false,
            wallpaper_color_gen: 0,
            expected_wallpaper_color_path: None,
            color_damper: ColorFieldDamper::new(ColorFieldDampingConfig::default()),
            last_edge_luma_p95: None,
            last_damper_step: None,
            idle_theme_trim_scheduled: false,
            ui_flush_scheduled: false,
            next_ai_request_id: 1,
            active_ai_request_id: None,
            stage_rail_active: false,
            stage_osd_disabled: stage_rail_bridge::stage_osd_disabled_from_env(),
            stage_tooltip_disabled: stage_rail_bridge::stage_tooltip_disabled_from_env(),
            stage_rail_dirty: false,
            last_stage_rail_state: None,
            last_stage_tray_anchor: None,
            residence_policy: initial_residence,
            eco_idle_trim_timer: None,
            _focus_timer_stage_sub: None,
            wallpaper,
            rail,
            rail_tooltip,
            quick_deck,
            dynamic_island,
            omniray,
            notif_drawer,
            ai_drawer,
            toast,
            osd,
            power,
            polkit,
            passkey,
        };
        coord.drain_css_errors();
        coord.sync_compositor_blur_all();

        let rc = Rc::new(RefCell::new(coord));

        {
            let weak_coord = Rc::downgrade(&rc);
            let sub = crate::surfaces::quick_deck::focus_timer::subscribe_rail_badge(Rc::new(
                move |_badge| {
                    if let Some(strong) = weak_coord.upgrade() {
                        let should_flush = {
                            let mut guard = strong.borrow_mut();
                            if guard.stage_rail_active {
                                guard.stage_rail_dirty = true;
                                true
                            } else {
                                false
                            }
                        };
                        if should_flush {
                            surfaces_lifecycle::schedule_coalesced_ui_flush(&strong);
                        }
                    }
                },
            ));
            rc.borrow_mut()._focus_timer_stage_sub = Some(sub);
        }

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
                let mut guard = strong.borrow_mut();
                guard.rail.refresh_clock();
                guard.sync_stage_rail_if_changed();
                // Check SQLite calendar_reminders for due reminders on the 15s clock tick.
                if !guard.model.ephemeral {
                    let (y, m, d, _, hh, mm) = crate::state::local_clock_parts();
                    let today_ymd = format!("{y:04}-{m:02}-{d:02}");
                    let now_hhmm = format!("{hh:02}:{mm:02}");
                    if let Ok(due_list) = guard
                        .model
                        .store
                        .claim_due_calendar_reminders(&today_ymd, &now_hhmm)
                        && !due_list.is_empty()
                    {
                        let loc = guard.model.locale();
                        for rem in due_list {
                            let ext_id = guard.model.next_notif_external_id;
                            guard.model.next_notif_external_id =
                                guard.model.next_notif_external_id.wrapping_add(1).max(1);
                            let app_name = niridesk_design::tr(loc, "日历提醒", "Calendar").to_string();
                            let body = match rem.time_hhmm.as_deref() {
                                Some(t) => format!("{today_ymd} {t}"),
                                None => format!(
                                    "{today_ymd} · {}",
                                    niridesk_design::tr(loc, "全天提醒", "All-day reminder")
                                ),
                            };
                            guard.ingest_notification(
                                crate::notifications_dbus::IncomingDbusNotification {
                                    app_name,
                                    replaces_id: 0,
                                    app_icon: "x-office-calendar-symbolic".to_string(),
                                    summary: rem.title,
                                    body,
                                    actions: Vec::new(),
                                    category: "calendar.reminder".to_string(),
                                    desktop_entry: "org.niridesk.Shell".to_string(),
                                    urgency: 1,
                                    expire_timeout_ms: 8000,
                                    sync_tag: None,
                                },
                                ext_id,
                                true,
                            );
                        }
                        if guard.is_notif_drawer_open() {
                            guard.notif_drawer.sync_from_model(&guard.model);
                        }
                    }
                }
                glib::ControlFlow::Continue
            });
        }

        if !rc.borrow().model.ephemeral {
            // Sync GTK/Portal/Browser/Neovim/Yazi themes with persisted `appearance.json` on boot.
            let (boot_dark, boot_light) =
                crate::state::resolve_theme_pair_from_appearance(&rc.borrow().model.user_state.appearance);
            let boot_is_dark = rc.borrow().model.theme.mode.is_dark();
            rc.borrow().backend.send(BackendCommand::WriteCrossAppThemePair {
                dark: Box::new(boot_dark),
                light: Box::new(boot_light),
                active_is_dark: boot_is_dark,
            });
            // Extract `init_wp` in its own statement so the temporary `RefCell` borrow
            // drops before `rc.borrow_mut()` (in Rust, temporaries in `if let` scrutinees
            // live across the entire `if let` block).
            let init_wp = rc.borrow().model.snapshot.wallpaper_path.clone();
            if let Some(init_wp) = init_wp {
                rc.borrow_mut().schedule_static_wallpaper_color_extraction(&init_wp);
            }
            if rc.borrow().is_rail_open() && rc.borrow().model.snapshot.rail_show_telemetry {
                rc.borrow().backend.send(BackendCommand::SampleHardwareOnce);
                Self::sync_deck_telemetry_timer(&rc, true);
            }
            stage_rail_bridge::schedule_or_cancel_eco_idle_trim(&rc);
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
        let runtime_criticals = gtk_log_guard::take_captured_gtk_criticals();
        if !runtime_criticals.is_empty() {
            self.model.gtk_warnings.extend(runtime_criticals);
        }
    }

    #[inline]
    pub fn is_rail_open(&self) -> bool {
        self.model.snapshot.rail_visible
    }

    #[inline]
    pub fn is_quick_deck_open(&self) -> bool {
        self.open_interactive.contains("niridesk-deck")
    }

    #[inline]
    pub fn is_dynamic_island_open(&self) -> bool {
        self.open_interactive.contains("niridesk-island")
    }

    #[inline]
    pub fn is_omniray_open(&self) -> bool {
        self.open_interactive.contains("niridesk-omniray")
    }

    #[inline]
    pub fn is_notif_drawer_open(&self) -> bool {
        self.open_interactive.contains("niridesk-notifications")
    }

    #[inline]
    pub fn is_ai_drawer_open(&self) -> bool {
        self.open_interactive.contains("niridesk-ai")
    }

    #[inline]
    pub fn is_power_open(&self) -> bool {
        self.open_interactive.contains("niridesk-power")
    }

    #[inline]
    pub fn is_polkit_open(&self) -> bool {
        self.open_interactive.contains("niridesk-polkit") && self.polkit.is_open()
    }

    #[inline]
    pub fn is_passkey_open(&self) -> bool {
        self.open_interactive.contains("niridesk-passkey") && self.passkey.is_open()
    }

    pub(super) fn is_surface_key_open(&self, key: &str) -> bool {
        match key {
            "niridesk-rail"
            | "niridesk-rail-apps"
            | "niridesk-rail-center"
            | "niridesk-rail-telemetry"
            | "niridesk-rail-end" => self.is_rail_open() && self.rail.island_should_be_visible(key),
            "niridesk-deck" => self.is_quick_deck_open(),
            "niridesk-island" => self.is_dynamic_island_open(),
            "niridesk-omniray" => self.is_omniray_open(),
            "niridesk-notifications" => self.is_notif_drawer_open(),
            "niridesk-ai" => self.is_ai_drawer_open(),
            "niridesk-power" => self.is_power_open(),
            "niridesk-polkit" => self.is_polkit_open(),
            "niridesk-passkey" => self.is_passkey_open(),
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
            out.push("niridesk-osd".to_string());
        }
        if self.toast.is_active() {
            out.push("niridesk-toast".to_string());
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
        if self.is_dynamic_island_open() {
            total = total.saturating_add(count_real_widgets(&self.dynamic_island.window));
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
        if self.is_passkey_open() {
            total = total.saturating_add(count_real_widgets(&self.passkey.window));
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

impl Drop for ShellCoordinator {
    fn drop(&mut self) {
        if let Some(src) = self.css_apply_timer.take() {
            src.remove();
        }
        if let Some(src) = self.deck_telemetry_timer.take() {
            src.remove();
        }
        if let Some(src) = self.island_hover_open_timer.take() {
            src.remove();
        }
        if let Some(src) = self.island_hover_close_timer.take() {
            src.remove();
        }
        if let Some(src) = self.island_rail_progress_timer.take() {
            src.remove();
        }
        if let Some(src) = self.eco_idle_trim_timer.take() {
            src.remove();
        }
        theme_engine::cancel_day_night_scheduler();
    }
}
