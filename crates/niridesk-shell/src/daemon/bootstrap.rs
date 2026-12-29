//! `ShellCoordinator` construction, initial CSS provider pre-warming, and `Drop` teardown.
//!
//! Responsibilities:
//! - Construct and wire the main-display `gtk4::CssProvider` and ephemeral adaptive-scrim overlay
//!   with parsing-error capture wired into `css_errors`.
//! - Instantiate all GTK4 layer-shell spatial surfaces, seed initial `ShellCoordinator` state,
//!   drain startup CSS/GTK diagnostics, sync compositor blur, and delegate post-build timer/signal
//!   wiring to `startup_wiring`.
//! - Cancel all coordinator-owned `glib::SourceId` timers, the day/night scheduler, and the
//!   wallpaper handoff timer on `Drop`.
//!
//! Non-responsibilities:
//! - Does not manage live theme swaps (`theme_engine`), surface map/unmap state machines
//!   (`surfaces_lifecycle`), or post-build background/clock subscriptions (`startup_wiring`).
//!
//! Safety & isolation:
//! - Runs strictly on the GTK4 main thread; `ShellCoordinator` lives inside `Rc<RefCell<Self>>`.
//! - `Drop` takes and removes every owned `glib::SourceId` to prevent dangling main-loop callbacks.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::rc::Rc;

use gtk4::prelude::WidgetExt;
use niridesk_design::{
    ColorFieldDamper, ColorFieldDampingConfig, ResolvedTheme, StageUiResidencePolicy,
    generate_shell_gtk4_css,
};
use niridesk_ipc::DaemonEvent;
use niridesk_sys::BrightnessBackend;
use tokio::sync::{broadcast, mpsc};

use super::startup_wiring::{remove_source_if_live, wire_startup_signals_and_timers};
use super::{
    CssCacheKey, ShellCoordinator, domain_pipelines, reclaim_budget, stage_rail_bridge,
    theme_engine,
};
use crate::backend::BackendHandle;
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::ai_drawer::AiDrawerSurface;
use crate::surfaces::dynamic_island::DynamicIslandSurface;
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

/// Hard cap on buffered CSS parsing errors before draining into `model.gtk_warnings`.
pub(super) const MAX_CAPTURED_CSS_ERRORS: usize = 64;

/// Append a formatted CSS parse error into `errs` while enforcing [`MAX_CAPTURED_CSS_ERRORS`].
pub(in crate::daemon) fn push_css_error<F: FnOnce() -> String>(
    errs: &Rc<RefCell<Vec<String>>>,
    make_msg: F,
) {
    let mut guard = errs.borrow_mut();
    if guard.len() >= MAX_CAPTURED_CSS_ERRORS {
        return;
    }
    guard.push(make_msg());
}

struct InitialCssProviders {
    css_provider: gtk4::CssProvider,
    adaptive_scrim_provider: gtk4::CssProvider,
    css_cache: HashMap<CssCacheKey, gtk4::CssProvider>,
    dynamic_css_order: VecDeque<CssCacheKey>,
}

/// Build and register the base application CSS provider and adaptive scrim overlay on the default
/// GDK display while capturing parsing errors into `css_errors`.
fn build_initial_css_providers(
    theme: &ResolvedTheme,
    css_errors: &Rc<RefCell<Vec<String>>>,
) -> InitialCssProviders {
    let mut css_cache: HashMap<CssCacheKey, gtk4::CssProvider> =
        HashMap::with_capacity(theme_engine::MAX_DYNAMIC_CSS_CACHE_ENTRIES + 1);
    let mut dynamic_css_order: VecDeque<CssCacheKey> =
        VecDeque::with_capacity(theme_engine::MAX_DYNAMIC_CSS_CACHE_ENTRIES + 1);

    let active_key = CssCacheKey::from_theme(theme);
    let css_provider = {
        let prov = gtk4::CssProvider::new();
        let errs_clone = Rc::clone(css_errors);
        let pid = theme.preset_id.clone();
        let dark = theme.mode.is_dark();
        let eye = theme.eye_care;
        let rm = theme.reduced_motion;
        prov.connect_parsing_error(move |_, section, err| {
            push_css_error(&errs_clone, || {
                format!(
                    "CSS parse error in {pid} (dark={dark}, eye={eye:?}, reduced={rm}) lines {}..{}: {}",
                    section.start_location().lines() + 1,
                    section.end_location().lines() + 1,
                    err
                )
            });
        });
        prov.load_from_string(&generate_shell_gtk4_css(theme));
        css_cache.insert(active_key.clone(), prov.clone());
        dynamic_css_order.push_back(active_key);
        prov
    };

    let adaptive_scrim_provider = {
        let prov = gtk4::CssProvider::new();
        let errs_clone = Rc::clone(css_errors);
        prov.connect_parsing_error(move |_, section, err| {
            push_css_error(&errs_clone, || {
                format!(
                    "CSS parse error in adaptive_scrim lines {}..{}: {}",
                    section.start_location().lines() + 1,
                    section.end_location().lines() + 1,
                    err
                )
            });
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

    InitialCssProviders {
        css_provider,
        adaptive_scrim_provider,
        css_cache,
        dynamic_css_order,
    }
}

impl ShellCoordinator {
    /// Construct all spatial surfaces, pre-warm theme CSS providers, and wire GTK4 timers/signals.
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
        let InitialCssProviders {
            css_provider,
            adaptive_scrim_provider,
            css_cache,
            dynamic_css_order,
        } = build_initial_css_providers(&model.theme, &css_errors);

        if let Some(sndbuf_bytes) = crate::wayland_bridge::tune_default_wayland_display_send_buffer()
        {
            tracing::debug!(sndbuf_bytes, "tuned GDK Wayland display socket SO_SNDBUF");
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
            preferences: Default::default(),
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
            kb_flush_timer: None,
            last_kb_flush: None,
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
            startup_clock_timer: None,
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
        coord.sync_overlay_rail_clearance();
        coord.sync_compositor_blur_all();

        let rc = Rc::new(RefCell::new(coord));
        let clock_timer_sid = wire_startup_signals_and_timers(&rc);
        rc.borrow_mut().startup_clock_timer = Some(clock_timer_sid);
        rc
    }
}

impl Drop for ShellCoordinator {
    fn drop(&mut self) {
        remove_source_if_live(&mut self.kb_flush_timer);
        remove_source_if_live(&mut self.css_apply_timer);
        remove_source_if_live(&mut self.deck_telemetry_timer);
        remove_source_if_live(&mut self.island_hover_open_timer);
        remove_source_if_live(&mut self.island_hover_close_timer);
        remove_source_if_live(&mut self.island_rail_progress_timer);
        remove_source_if_live(&mut self.eco_idle_trim_timer);
        remove_source_if_live(&mut self.startup_clock_timer);
        theme_engine::cancel_day_night_scheduler();
        domain_pipelines::cancel_wallpaper_hide_timer();
        reclaim_budget::cancel_pending_allocator_trim();
    }
}
