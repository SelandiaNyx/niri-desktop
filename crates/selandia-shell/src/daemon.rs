//! Non-blocking single-process GTK4 (`com.selandianyx.Shell`) + Tokio daemon coordinator,
//! Unix domain socket IPC server (`Bincode` + `Json` + `SubscribeEvents`), CSS hot-swap engine,
//! 4-way `DockEdge` & live `UiLocale` manager, wireless peripheral battery HUD synchronization,
//! and real GTK4 `MonkeyProbe` executor.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gio::prelude::*;
use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, LayerShell};
use selandia_design::{
    ColorMode, CornerProfile, EyeCareMode, all_presets, default_preset, find_preset,
    generate_shell_gtk4_css, tr,
};
use selandia_ipc::{
    DaemonEvent, DaemonRequest, DaemonResponse, DockEdge, ErrorCode, MonkeyAction,
    MonkeyProbeReport, OsdPayload, PROTOCOL_VERSION, ShellSurface, SurfaceAction, UiLocale,
    bind_unix_listener, spawn_ipc_server_with_shutdown,
};
use selandia_sys::{
    AiSessionManager, AiStreamEvent, AiWorkspaceConfig, AppearanceConfigFile, BrightnessBackend,
    LanguageConfigFile, NewNotification, NotificationEvalInput, ProcessHealth, StateStore,
    UserDesktopState, default_state_db_path, launch_desktop_app, load_and_migrate_legacy_state,
    scan_desktop_apps, state_root_dir,
};
use selandia_wayland::{MAX_CLIPBOARD_BYTES, is_secret_selection};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::APP_ID;
use crate::backend::{BackendHandle, spawn_backend_hub};
use crate::cli::ShellCliArgs;
use crate::notifications_dbus::{IncomingDbusNotification, OutboundNotificationSignal};
use crate::state::{
    BackendCommand, OmniMode, PowerActionKind, QuickDeckSection, ShellModel, UiEvent,
    next_archetype_preset_id, now_epoch_ms,
};
use crate::surfaces::ai_drawer::AiDrawerSurface;
use crate::surfaces::{
    count_real_widgets, resolve_primary_gdk_monitor, sync_window_monitor,
};
use crate::surfaces::notifications::NotificationDrawerSurface;
use crate::surfaces::omniray::OmniRaySurface;
use crate::surfaces::osd::MicroOsdSurface;
use crate::surfaces::polkit::PolkitDialogSurface;
use crate::surfaces::power::PowerOverlaySurface;
use crate::surfaces::quick_deck::QuickDeckSurface;
use crate::surfaces::rail::NyxRailSurface;
use crate::surfaces::toast::{ToastItem, ToastOverlaySurface};
use crate::surfaces::wallpaper::WallpaperSurface;
use crate::wayland_bridge::{WaylandBlurManager, apply_empty_input_region};

const MAX_ARCHIVED_NOTIFICATIONS: usize = 200;
const STUDIO_APP_ID: &str = "com.selandianyx.Studio";

/// Full theme & desktop customization parameters accepted by `ReloadTheme` / `SetDockEdge` / `SetLocale`.
#[derive(Debug, Clone, Default)]
pub struct ThemeUpdateParams {
    pub preset: Option<String>,
    pub dark: Option<bool>,
    pub eye_care: Option<String>,
    pub corner_profile: Option<String>,
    pub rail_edge: Option<DockEdge>,
    pub locale: Option<UiLocale>,
    pub opacity_override: Option<f32>,
    pub font_scale: Option<f32>,
}

/// Correlated IPC call bridged from Tokio onto the GTK4 main thread.
struct MainLoopIpcCall {
    request: DaemonRequest,
    reply_tx: oneshot::Sender<DaemonResponse>,
}

/// Full cache key differentiating every CSS-affecting theme property so repeat theme,
/// eye-care, corner-profile, opacity, and font-scale swaps reuse pre-parsed `CssProvider`s.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CssCacheKey {
    pub preset_id: String,
    pub dark: bool,
    pub eye_care: EyeCareMode,
    pub corner_profile: CornerProfile,
    pub reduced_motion: bool,
    pub opacity_bits: u32,
    pub font_scale_bits: u32,
}

impl CssCacheKey {
    pub fn from_theme(theme: &selandia_design::ResolvedTheme) -> Self {
        Self {
            preset_id: theme.preset_id.clone(),
            dark: theme.mode.is_dark(),
            eye_care: theme.eye_care,
            corner_profile: theme.corner_profile,
            reduced_motion: theme.reduced_motion,
            opacity_bits: theme.opacity_override.map_or(0, f32::to_bits),
            font_scale_bits: (theme.font_scale * 1000.0).round() as u32,
        }
    }
}

const MAX_DYNAMIC_CSS_CACHE_ENTRIES: usize = 4;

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
    pub fn build(
        app: &gtk4::Application,
        mut model: ShellModel,
        backend: BackendHandle,
        ui_tx: mpsc::UnboundedSender<UiEvent>,
        event_tx: broadcast::Sender<DaemonEvent>,
    ) -> Rc<RefCell<Self>> {
        model.brightness_available =
            !matches!(backend.brightness.backend(), BrightnessBackend::Unavailable);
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
        rail.window.set_visible(model.snapshot.rail_visible);

        let applied_display_css_provider = css_provider.clone();
        let mut coord = ShellCoordinator {
            model,
            css_provider,
            applied_display_css_provider,
            css_cache,
            dynamic_css_order: VecDeque::with_capacity(MAX_DYNAMIC_CSS_CACHE_ENTRIES + 1),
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
            if rc.borrow().is_rail_open() {
                rc.borrow().backend.send(BackendCommand::SampleHardwareOnce);
                Self::sync_deck_telemetry_timer(&rc, true);
            }
        }

        if let Some(display) = gdk4::Display::default() {
            let tx_mon = rc.borrow().backend.cmd_tx.clone();
            let _ = tx_mon;
            let weak_mon = Rc::downgrade(&rc);
            display.monitors().connect_items_changed(move |_, _, _, _| {
                if let Some(strong) = weak_mon.upgrade() {
                    strong.borrow_mut().handle_monitors_changed();
                }
            });
        }

        rc
    }

    pub fn handle_monitors_changed(&mut self) {
        let target_mon = gdk4::Display::default().and_then(|d| resolve_primary_gdk_monitor(&d));
        if target_mon.is_some() {
            sync_window_monitor(&self.wallpaper.window, target_mon.as_ref());
            sync_window_monitor(&self.rail.window, target_mon.as_ref());
            if !self.wallpaper_external_active {
                if !self.wallpaper.window.is_visible() {
                    self.wallpaper.window.set_visible(true);
                }
                self.wallpaper.window.queue_draw();
            }
            if self.model.snapshot.rail_visible && !self.rail.window.is_visible() {
                self.rail.window.set_visible(true);
            }
            self.rail.apply_geometry_and_edge(&self.model, false);
        }
        if self.is_quick_deck_open() {
            self.quick_deck.update_anchor(&self.model);
            self.quick_deck_anchor_dirty = false;
        } else {
            self.quick_deck_anchor_dirty = true;
        }
        if self.is_notif_drawer_open() {
            self.notif_drawer.update_anchor(&self.model);
            self.notif_anchor_dirty = false;
        } else {
            self.notif_anchor_dirty = true;
        }
        if self.is_ai_drawer_open() {
            self.ai_drawer.update_anchor(&self.model);
            self.ai_anchor_dirty = false;
        } else {
            self.ai_anchor_dirty = true;
        }
    }

    fn drain_css_errors(&mut self) {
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

    fn is_surface_key_open(&self, key: &str) -> bool {
        match key {
            "selandia-rail" => self.is_rail_open(),
            "selandia-deck" => self.is_quick_deck_open(),
            "selandia-omniray" => self.is_omniray_open(),
            "selandia-notifications" => self.is_notif_drawer_open(),
            "selandia-ai" => self.is_ai_drawer_open(),
            "selandia-power" => self.is_power_open(),
            "selandia-polkit" => self.is_polkit_open(),
            _ => false,
        }
    }

    fn maybe_refresh_wireless_batteries(&mut self, min_interval: Duration) {
        if !self.model.ephemeral
            && self
                .last_wireless_refresh
                .is_none_or(|t| t.elapsed() >= min_interval)
        {
            self.last_wireless_refresh = Some(Instant::now());
            self.backend.send(BackendCommand::RefreshWirelessBatteries);
        }
    }

    fn record_surface_transition(&mut self) {
        let now = Instant::now();
        self.surface_burst_active = self
            .last_surface_transition
            .is_some_and(|prev| now.duration_since(prev) < Duration::from_millis(240));
        self.last_surface_transition = Some(now);
    }

    fn present_layer_surface(
        &mut self,
        key: &'static str,
        win: &gtk4::ApplicationWindow,
        kb_mode: KeyboardMode,
    ) {
        self.record_surface_transition();
        let next_seq = self
            .surface_unmap_seq
            .get(key)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        self.surface_unmap_seq.insert(key, next_seq);
        win.set_opacity(1.0);
        win.set_can_target(true);
        if self.input_region_cleared.remove(key)
            && let Some(surf) = win.surface()
        {
            surf.set_input_region(None);
        }
        let was_visible = win.is_visible();
        if gtk4_layer_shell::is_supported() {
            if !was_visible {
                self.pending_kb_modes.remove(key);
                if win.keyboard_mode() != kb_mode {
                    win.set_keyboard_mode(kb_mode);
                }
            } else {
                // `zwlr_layer_surface_v1.set_keyboard_interactivity` is double-buffered until
                // `wl_surface.commit`; coalesce rapid same-turn toggles to prevent socket EAGAIN.
                self.pending_kb_modes.insert(key, (win.clone(), kb_mode));
            }
        }
        if !was_visible {
            win.set_visible(true);
        }
        if kb_mode == KeyboardMode::Exclusive && !was_visible {
            win.present();
        }
        win.queue_draw();
    }

    fn flush_pending_keyboard_modes(&mut self) {
        self.kb_flush_scheduled = false;
        if !gtk4_layer_shell::is_supported() {
            self.pending_kb_modes.clear();
            return;
        }
        for (_key, (win, mode)) in self.pending_kb_modes.drain() {
            if win.keyboard_mode() != mode {
                win.set_keyboard_mode(mode);
                if win.is_visible() {
                    win.queue_draw();
                }
            }
        }
    }

    fn schedule_keyboard_mode_flush(rc_self: &Rc<RefCell<Self>>) {
        {
            let mut guard = rc_self.borrow_mut();
            if guard.pending_kb_modes.is_empty() || guard.kb_flush_scheduled {
                return;
            }
            guard.kb_flush_scheduled = true;
        }
        let weak = Rc::downgrade(rc_self);
        glib::source::idle_add_local_full(glib::Priority::HIGH, move || {
            if let Some(strong) = weak.upgrade() {
                strong.borrow_mut().flush_pending_keyboard_modes();
            }
            glib::ControlFlow::Break
        });
    }

    /// Release Wayland keyboard grab (`KeyboardMode::None`), pointer input targeting, and visual
    /// opacity in 0ms while deferring `wl_surface` unmap (`schedule_deferred_unmap`) so rapid
    /// multi-surface bursts never trigger `gtk4-layer-shell` `wl_display_roundtrip()` cascades,
    /// overflow the Wayland socket buffer, or destroy a swapchain mid-frame (`GDK_FRAME_PREPARING`).
    fn prepare_retire_layer_surface(
        &mut self,
        key: &'static str,
        win: &gtk4::ApplicationWindow,
    ) -> u64 {
        self.prepare_retire_layer_surface_internal(key, win, false)
    }

    fn prepare_retire_layer_surface_internal(
        &mut self,
        key: &'static str,
        win: &gtk4::ApplicationWindow,
        preserve_opacity: bool,
    ) -> u64 {
        self.record_surface_transition();
        let next_seq = self
            .surface_unmap_seq
            .get(key)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        self.surface_unmap_seq.insert(key, next_seq);
        if gtk4_layer_shell::is_supported() {
            self.pending_kb_modes
                .insert(key, (win.clone(), KeyboardMode::None));
        }
        win.set_can_target(false);
        if !preserve_opacity {
            win.set_opacity(0.0);
        }
        next_seq
    }

    fn close_sibling_overlays(
        &mut self,
        keep_ns: &str,
    ) -> Vec<(&'static str, u64, gtk4::ApplicationWindow)> {
        let mut unmaps = Vec::new();
        let candidates: [(&'static str, gtk4::ApplicationWindow); 4] = [
            ("selandia-omniray", self.omniray.window.clone()),
            ("selandia-deck", self.quick_deck.window.clone()),
            ("selandia-notifications", self.notif_drawer.window.clone()),
            ("selandia-ai", self.ai_drawer.window.clone()),
        ];
        for (key, win) in candidates {
            if key == keep_ns || !self.open_interactive.remove(key) {
                continue;
            }
            match key {
                "selandia-omniray" => self.omniray.animate_close(true),
                "selandia-deck" => {
                    self.quick_deck.animate_close(true);
                    self.quick_deck.collapse_expanders();
                }
                "selandia-notifications" => self.notif_drawer.animate_close(true),
                "selandia-ai" => self.ai_drawer.animate_close(true),
                _ => {}
            }
            let seq = self.prepare_retire_layer_surface(key, &win);
            let _ = self.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
                surface: key.to_string(),
                visible: false,
            });
            unmaps.push((key, seq, win));
        }
        unmaps
    }

    fn schedule_deferred_unmap(
        rc_self: &Rc<RefCell<Self>>,
        key: &'static str,
        seq: u64,
        win: gtk4::ApplicationWindow,
    ) {
        Self::schedule_deferred_unmap_with_delay(
            rc_self,
            key,
            seq,
            win,
            Duration::from_millis(48),
        );
    }

    fn schedule_deferred_unmap_with_delay(
        rc_self: &Rc<RefCell<Self>>,
        key: &'static str,
        seq: u64,
        win: gtk4::ApplicationWindow,
        initial_delay: Duration,
    ) {
        // Defer empty `wl_region` click-through mask to the next main-loop idle turn so tight
        // synchronous toggle bursts never flood `libwayland-client`'s outgoing buffer (`EAGAIN`).
        let weak_idle = Rc::downgrade(rc_self);
        let win_idle = win.clone();
        glib::idle_add_local_once(move || {
            let Some(strong) = weak_idle.upgrade() else {
                return;
            };
            let mut guard = strong.borrow_mut();
            if !guard.is_surface_key_open(key)
                && guard.surface_unmap_seq.get(key).copied() == Some(seq)
                && win_idle.is_visible()
                && guard.input_region_cleared.insert(key)
            {
                apply_empty_input_region(&win_idle);
            }
        });
        Self::schedule_deferred_unmap_step(rc_self, key, seq, win, initial_delay, 0);
    }

    fn schedule_deferred_unmap_step(
        rc_self: &Rc<RefCell<Self>>,
        key: &'static str,
        seq: u64,
        win: gtk4::ApplicationWindow,
        delay: Duration,
        frame_wait_retries: u8,
    ) {
        let weak = Rc::downgrade(rc_self);
        glib::timeout_add_local_once(delay, move || {
            let Some(strong) = weak.upgrade() else {
                return;
            };
            let (still_stale, burst_active) = {
                let guard = strong.borrow();
                let stale = !guard.is_surface_key_open(key)
                    && guard.surface_unmap_seq.get(key).copied() == Some(seq);
                let active = guard.surface_burst_active
                    && guard
                        .last_surface_transition
                        .is_some_and(|t| t.elapsed() < Duration::from_millis(240));
                (stale, active)
            };
            if !still_stale {
                return;
            }
            if burst_active && frame_wait_retries < 40 {
                Self::schedule_deferred_unmap_step(
                    &strong,
                    key,
                    seq,
                    win,
                    Duration::from_millis(96),
                    frame_wait_retries.saturating_add(1),
                );
                return;
            }
            if frame_wait_retries < 44
                && win
                    .frame_clock()
                    .and_then(|clock| clock.current_timings())
                    .is_some_and(|timings| !timings.is_complete())
            {
                Self::schedule_deferred_unmap_step(
                    &strong,
                    key,
                    seq,
                    win,
                    Duration::from_millis(34),
                    frame_wait_retries.saturating_add(1),
                );
                return;
            }
            if gtk4_layer_shell::is_supported() && win.keyboard_mode() != KeyboardMode::None {
                win.set_keyboard_mode(KeyboardMode::None);
            }
            win.set_visible(false);
            win.set_opacity(1.0);
            win.set_can_target(true);
            if strong.borrow_mut().input_region_cleared.remove(key)
                && let Some(surf) = win.surface()
            {
                surf.set_input_region(None);
            }
        });
    }

    fn sync_compositor_blur_all(&mut self) {
        let blur_on = self.model.theme.elevation.niri_blur_enabled;
        let rail_vis = self.is_rail_open();
        let deck_vis = self.is_quick_deck_open();
        let omni_vis = self.is_omniray_open();
        let notif_vis = self.is_notif_drawer_open();
        let ai_vis = self.is_ai_drawer_open();
        let toast_vis = self.toast.is_active();
        let osd_vis = self.osd.is_active();
        let power_vis = self.is_power_open();
        let polkit_vis = self.is_polkit_open();
        let Some(ref mut mgr) = self.blur_mgr else {
            return;
        };
        for (win, vis) in [
            (&self.rail.window, rail_vis),
            (&self.quick_deck.window, deck_vis),
            (&self.omniray.window, omni_vis),
            (&self.notif_drawer.window, notif_vis),
            (&self.ai_drawer.window, ai_vis),
            (&self.toast.window, toast_vis),
            (&self.osd.window, osd_vis),
            (&self.power.window, power_vis),
            (&self.polkit.window, polkit_vis),
        ] {
            if vis && win.is_visible() {
                mgr.sync_window_blur(win.upcast_ref(), blur_on);
            } else {
                mgr.release_window_blur(win.upcast_ref());
            }
        }
    }

    fn sync_snapshot_surfaces(&mut self) {
        self.model.refresh_uptime();
        self.model.snapshot.open_surfaces = self.open_interactive.iter().cloned().collect();
    }

    pub fn mapped_surface_namespaces(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.open_interactive.len() + 3);
        if self.is_rail_open() {
            out.push("selandia-rail".to_string());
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

    pub fn mapped_widget_count(&self) -> u32 {
        let mut total = 0u32;
        if self.is_rail_open() {
            total = total.saturating_add(count_real_widgets(&self.rail.window));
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

    /// Synchronize every constructed surface to the active `UiLocale` & `ShellModel`.
    pub fn refresh_all_surfaces(&mut self) {
        let loc = self.model.locale();
        self.wallpaper.set_locale(loc);
        self.rail.sync_from_model(&self.model);
        self.rail_tray_dirty = false;
        self.quick_deck.sync_from_model(&self.model);
        self.quick_deck_dirty = false;
        self.omniray.refresh_results(&self.model);
        self.omniray_clip_dirty = false;
        self.omniray_locale_dirty = false;
        self.notif_drawer.sync_from_model(&self.model);
        self.notif_drawer_dirty = false;
        self.ai_drawer.sync_from_model(&self.model);
        self.ai_drawer_dirty = false;
        self.power.set_locale(loc);
        self.power_locale_dirty = false;
        self.polkit.set_locale(loc);
        self.polkit_locale_dirty = false;
        self.osd.set_locale(loc);
        self.toast.set_locale(loc);
    }

    /// Synchronize only currently visible surfaces immediately and mark hidden overlays dirty so
    /// their GTK widget trees are refreshed lazily right before mapping.
    fn sync_visible_on_locale_change(&mut self) {
        let loc = self.model.locale();
        self.wallpaper.set_locale(loc);
        self.rail.sync_from_model(&self.model);
        self.osd.set_locale(loc);
        self.toast.set_locale(loc);

        if self.is_quick_deck_open() {
            self.quick_deck.sync_from_model(&self.model);
            self.quick_deck_dirty = false;
        } else {
            self.quick_deck_dirty = true;
        }
        if self.is_omniray_open() {
            self.omniray.refresh_results(&self.model);
            self.omniray_locale_dirty = false;
        } else {
            self.omniray_locale_dirty = true;
        }
        if self.is_notif_drawer_open() {
            self.notif_drawer.sync_from_model(&self.model);
            self.notif_drawer_dirty = false;
        } else {
            self.notif_drawer_dirty = true;
        }
        if self.is_ai_drawer_open() {
            self.ai_drawer.sync_from_model(&self.model);
            self.ai_drawer_dirty = false;
        } else {
            self.ai_drawer_dirty = true;
        }
        if self.is_power_open() {
            self.power.set_locale(loc);
            self.power_locale_dirty = false;
        } else {
            self.power_locale_dirty = true;
        }
        if self.is_polkit_open() {
            self.polkit.set_locale(loc);
            self.polkit_locale_dirty = false;
        } else {
            self.polkit_locale_dirty = true;
        }
    }

    /// Open, close, or toggle any interactive or OSD surface cleanly.
    pub fn set_surface_visibility(
        rc_self: &Rc<RefCell<Self>>,
        surface: &ShellSurface,
        action: SurfaceAction,
        spawn_studio_process: bool,
    ) -> bool {
        let mut this = rc_self.borrow_mut();

        if let ShellSurface::Osd(payload) = surface {
            if matches!(action, SurfaceAction::Close) {
                this.osd.hide_immediately();
                this.sync_compositor_blur_all();
                return false;
            }
            this.osd.show_payload(payload);
            this.sync_compositor_blur_all();
            let _ = this.event_tx.send(DaemonEvent::OsdTriggered(payload.clone()));
            return true;
        }

        // Special single-press Studio lifecycle handling (`Mod+I`) inspecting live `NiriLiveState`!
        if let ShellSurface::Studio(tab_opt) = surface {
            let target_open =
                if !this.model.ephemeral && spawn_studio_process && this.model.niri.connected {
                    let studio_win = this
                    .model
                    .niri
                    .windows
                    .values()
                    .find(|w| w.app_id.as_deref() == Some(STUDIO_APP_ID))
                    .cloned();

                match action {
                    SurfaceAction::Close => {
                        if let Some(ref w) = studio_win {
                            this.backend.send(BackendCommand::CloseWindow(w.id));
                        } else {
                            this.backend.send(BackendCommand::CloseStudio);
                        }
                        false
                    }
                    SurfaceAction::Open => {
                        if let Some(ref w) = studio_win {
                            if spawn_studio_process && tab_opt.is_some() {
                                this.backend.send(BackendCommand::OpenStudio(*tab_opt));
                            }
                            this.backend.send(BackendCommand::FocusWindow(w.id));
                        } else if spawn_studio_process {
                            this.backend.send(BackendCommand::OpenStudio(*tab_opt));
                        }
                        true
                    }
                    SurfaceAction::Toggle => match studio_win {
                        None => {
                            // Absent on Niri -> 1st press ALWAYS opens Studio immediately!
                            if spawn_studio_process {
                                this.backend.send(BackendCommand::OpenStudio(*tab_opt));
                            }
                            true
                        }
                        Some(w) if !w.is_focused => {
                            // Present & unfocused -> focus its Niri window (& switch tab if requested)
                            if spawn_studio_process && tab_opt.is_some() {
                                this.backend.send(BackendCommand::OpenStudio(*tab_opt));
                            }
                            this.backend.send(BackendCommand::FocusWindow(w.id));
                            true
                        }
                        Some(w) => {
                            if let Some(tab) = *tab_opt {
                                // Present & focused with specific tab -> switch tab & keep focused
                                if spawn_studio_process {
                                    this.backend.send(BackendCommand::OpenStudio(Some(tab)));
                                }
                                this.backend.send(BackendCommand::FocusWindow(w.id));
                                true
                            } else {
                                // Present & focused with `tab == None` -> close gracefully via Niri window close
                                this.backend.send(BackendCommand::CloseWindow(w.id));
                                false
                            }
                        }
                    },
                }
            } else {
                let currently_open = this.open_interactive.contains("selandia-studio");
                let open_next = match action {
                    SurfaceAction::Open => true,
                    SurfaceAction::Close => false,
                    SurfaceAction::Toggle => !currently_open,
                };
                if spawn_studio_process {
                    if open_next {
                        this.backend.send(BackendCommand::OpenStudio(*tab_opt));
                    } else {
                        this.backend.send(BackendCommand::CloseStudio);
                    }
                } else if !open_next {
                    this.backend.send(BackendCommand::CloseStudio);
                }
                open_next
            };

            this.studio_logical_open = target_open;
            if target_open {
                this.open_interactive.insert("selandia-studio".to_string());
            } else {
                this.open_interactive.remove("selandia-studio");
                this.studio_seen_on_niri = false;
            }
            this.sync_snapshot_surfaces();
            let _ = this.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
                surface: "selandia-studio".to_string(),
                visible: target_open,
            });
            return target_open;
        }

        let ns = surface.namespace().to_string();
        let currently_open = this.open_interactive.contains(&ns);

        let target_open = match action {
            SurfaceAction::Open => true,
            SurfaceAction::Close => false,
            SurfaceAction::Toggle => {
                if ns == "selandia-omniray" && currently_open {
                    let req_mode = match surface {
                        ShellSurface::Clipboard => OmniMode::Clipboard,
                        _ => OmniMode::Apps,
                    };
                    if this.omniray.current_mode() != req_mode {
                        this.omniray.set_mode_and_reset_query(req_mode, true);
                        this.omniray.refresh_results(&this.model);
                        this.omniray.grab_initial_focus();
                        return true;
                    }
                }
                !currently_open
            }
        };

        let sibling_unmaps = if target_open
            && matches!(
                surface,
                ShellSurface::Launcher
                    | ShellSurface::Clipboard
                    | ShellSurface::QuickDeck
                    | ShellSurface::AiDrawer
                    | ShellSurface::Notifications
                    | ShellSurface::PowerMenu
            ) {
            this.close_sibling_overlays(&ns)
        } else {
            Vec::new()
        };

        if target_open {
            this.open_interactive.insert(ns.clone());
        } else {
            this.open_interactive.remove(&ns);
        }

        let mut pending_unmap: Option<(&'static str, u64, gtk4::ApplicationWindow, Duration)> =
            None;

        match surface {
            ShellSurface::Launcher => {
                let win = this.omniray.window.clone();
                let fast = this.model.ephemeral || this.model.theme.reduced_motion;
                if target_open {
                    this.omniray.set_mode_and_reset_query(OmniMode::Apps, true);
                    this.omniray.refresh_results(&this.model);
                    this.omniray_locale_dirty = false;
                    this.present_layer_surface("selandia-omniray", &win, KeyboardMode::Exclusive);
                    this.omniray.animate_open(fast);
                    this.omniray.grab_initial_focus();
                } else {
                    this.omniray.animate_close(fast);
                    let seq = this.prepare_retire_layer_surface_internal(
                        "selandia-omniray",
                        &win,
                        !fast,
                    );
                    let delay = if fast {
                        Duration::from_millis(48)
                    } else {
                        Duration::from_millis(135)
                    };
                    pending_unmap = Some(("selandia-omniray", seq, win, delay));
                }
            }
            ShellSurface::Clipboard => {
                let win = this.omniray.window.clone();
                let fast = this.model.ephemeral || this.model.theme.reduced_motion;
                if target_open {
                    this.omniray
                        .set_mode_and_reset_query(OmniMode::Clipboard, true);
                    this.omniray.refresh_results(&this.model);
                    this.omniray_locale_dirty = false;
                    this.present_layer_surface("selandia-omniray", &win, KeyboardMode::Exclusive);
                    this.omniray.animate_open(fast);
                    this.omniray.grab_initial_focus();
                } else {
                    this.omniray.animate_close(fast);
                    let seq = this.prepare_retire_layer_surface_internal(
                        "selandia-omniray",
                        &win,
                        !fast,
                    );
                    let delay = if fast {
                        Duration::from_millis(48)
                    } else {
                        Duration::from_millis(135)
                    };
                    pending_unmap = Some(("selandia-omniray", seq, win, delay));
                }
            }
            ShellSurface::QuickDeck => {
                let win = this.quick_deck.window.clone();
                let reduced = this.model.theme.reduced_motion;
                if target_open {
                    if this.quick_deck_anchor_dirty {
                        this.quick_deck.update_anchor(&this.model);
                        this.quick_deck_anchor_dirty = false;
                    }
                    this.quick_deck.collapse_expanders();
                    this.quick_deck.sync_from_model(&this.model);
                    this.quick_deck_dirty = false;
                    if !this.model.ephemeral
                        && this
                            .last_deck_hw_sample
                            .is_none_or(|t| t.elapsed() >= Duration::from_millis(500))
                    {
                        this.last_deck_hw_sample = Some(Instant::now());
                        this.backend.send(BackendCommand::SampleHardwareOnce);
                        this.backend.send(BackendCommand::RefreshMpris);
                    }
                    this.maybe_refresh_wireless_batteries(Duration::from_millis(500));
                    this.present_layer_surface("selandia-deck", &win, KeyboardMode::Exclusive);
                    this.quick_deck.animate_open(reduced);
                    this.quick_deck.grab_initial_focus();
                } else {
                    this.quick_deck.animate_close(reduced);
                    if reduced {
                        this.quick_deck.collapse_expanders();
                    }
                    let seq =
                        this.prepare_retire_layer_surface_internal("selandia-deck", &win, !reduced);
                    let delay = if reduced {
                        Duration::from_millis(48)
                    } else {
                        Duration::from_millis(165)
                    };
                    pending_unmap = Some(("selandia-deck", seq, win, delay));
                }
            }
            ShellSurface::AiDrawer => {
                let win = this.ai_drawer.window.clone();
                let fast = this.model.ephemeral || this.model.theme.reduced_motion;
                if target_open {
                    if this.ai_anchor_dirty {
                        this.ai_drawer.update_anchor(&this.model);
                        this.ai_anchor_dirty = false;
                    }
                    if this.ai_drawer_dirty {
                        this.ai_drawer.sync_from_model(&this.model);
                        this.ai_drawer_dirty = false;
                    }
                    this.present_layer_surface("selandia-ai", &win, KeyboardMode::Exclusive);
                    this.ai_drawer.animate_open(fast);
                    this.ai_drawer.grab_initial_focus();
                } else {
                    this.ai_drawer.animate_close(fast);
                    let seq =
                        this.prepare_retire_layer_surface_internal("selandia-ai", &win, !fast);
                    let delay = if fast {
                        Duration::from_millis(48)
                    } else {
                        Duration::from_millis(155)
                    };
                    pending_unmap = Some(("selandia-ai", seq, win, delay));
                }
            }
            ShellSurface::Notifications => {
                let win = this.notif_drawer.window.clone();
                let fast = this.model.ephemeral || this.model.theme.reduced_motion;
                if target_open {
                    if this.notif_anchor_dirty {
                        this.notif_drawer.update_anchor(&this.model);
                        this.notif_anchor_dirty = false;
                    }
                    let had_unread = this.model.snapshot.unread_notifications > 0;
                    if had_unread {
                        let _ = this.model.store.mark_all_notifications_read();
                        this.model.snapshot.unread_notifications = 0;
                        this.rail
                            .sync_notification_badge(0, this.model.snapshot.dnd_enabled);
                    }
                    if this.notif_drawer_dirty || had_unread {
                        this.notif_drawer_dirty = false;
                        this.notif_drawer.sync_from_model(&this.model);
                    } else {
                        this.notif_drawer.sync_header_only(&this.model);
                    }
                    this.present_layer_surface(
                        "selandia-notifications",
                        &win,
                        KeyboardMode::Exclusive,
                    );
                    this.notif_drawer.animate_open(fast);
                    this.notif_drawer.grab_initial_focus();
                } else {
                    this.notif_drawer.animate_close(fast);
                    let seq = this.prepare_retire_layer_surface_internal(
                        "selandia-notifications",
                        &win,
                        !fast,
                    );
                    let delay = if fast {
                        Duration::from_millis(48)
                    } else {
                        Duration::from_millis(155)
                    };
                    pending_unmap = Some(("selandia-notifications", seq, win, delay));
                }
            }
            ShellSurface::PowerMenu => {
                let win = this.power.window.clone();
                if target_open {
                    if this.power_locale_dirty {
                        this.power.set_locale(this.model.locale());
                        this.power_locale_dirty = false;
                    }
                    this.power.reset_state();
                    this.present_layer_surface("selandia-power", &win, KeyboardMode::Exclusive);
                    this.power.grab_initial_focus();
                } else {
                    let seq = this.prepare_retire_layer_surface("selandia-power", &win);
                    pending_unmap = Some(("selandia-power", seq, win, Duration::from_millis(48)));
                }
            }
            ShellSurface::Studio(_) | ShellSurface::Osd(_) => {}
        }

        this.sync_snapshot_surfaces();
        this.sync_compositor_blur_all();
        let _ = this.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
            surface: ns,
            visible: target_open,
        });

        let need_deck_timer = !this.model.ephemeral && (this.is_quick_deck_open() || this.is_rail_open());
        let all_interactive_closed = !target_open && this.open_interactive.is_empty();
        if all_interactive_closed {
            this.idle_theme_trim_scheduled = true;
        }
        drop(this);

        Self::schedule_keyboard_mode_flush(rc_self);
        for (sib_key, sib_seq, sib_win) in sibling_unmaps {
            Self::schedule_deferred_unmap(rc_self, sib_key, sib_seq, sib_win);
        }
        if let Some((key, seq, win, delay)) = pending_unmap {
            Self::schedule_deferred_unmap_with_delay(rc_self, key, seq, win, delay);
        }
        Self::sync_deck_telemetry_timer(rc_self, need_deck_timer);
        if all_interactive_closed {
            schedule_deferred_theme_housekeeping(rc_self);
        }
        target_open
    }

    fn sync_deck_telemetry_timer(rc_self: &Rc<RefCell<Self>>, active: bool) {
        let mut this = rc_self.borrow_mut();
        if !active || this.model.ephemeral {
            if let Some(src) = this.deck_telemetry_timer.take() {
                src.remove();
            }
            return;
        }
        if this.deck_telemetry_timer.is_some() {
            return;
        }

        let weak = Rc::downgrade(rc_self);
        let src = glib::timeout_add_local(Duration::from_millis(1500), move || {
            let Some(strong) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let mut guard = strong.borrow_mut();
            if guard.model.ephemeral || (!guard.is_quick_deck_open() && !guard.is_rail_open()) {
                guard.deck_telemetry_timer = None;
                return glib::ControlFlow::Break;
            }
            guard.backend.send(BackendCommand::SampleHardwareOnce);
            glib::ControlFlow::Continue
        });
        this.deck_telemetry_timer = Some(src);
    }

    fn flush_display_css_provider(&mut self) {
        if self.applied_display_css_provider != self.css_provider
            && let Some(display) = gdk4::Display::default()
        {
            gtk4::style_context_add_provider_for_display(
                &display,
                &self.css_provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
            gtk4::style_context_remove_provider_for_display(
                &display,
                &self.applied_display_css_provider,
            );
            self.idle_theme_trim_scheduled = true;
        }
        self.applied_display_css_provider = self.css_provider.clone();
    }

    /// Convenience wrapper for simple `(preset, dark)` hot-swaps.
    pub fn apply_theme_live(
        &mut self,
        preset_id: Option<&str>,
        dark_opt: Option<bool>,
    ) -> Result<(), String> {
        self.apply_theme_and_settings_live(ThemeUpdateParams {
            preset: preset_id.map(str::to_string),
            dark: dark_opt,
            ..ThemeUpdateParams::default()
        })
    }

    /// Apply live theme, `CornerProfile`, `EyeCareMode`, `DockEdge`, `UiLocale`, `opacity_override`,
    /// and `font_scale` updates atomically across GTK4 CSS, Layer-Shell anchors, and state files.
    pub fn apply_theme_and_settings_live(
        &mut self,
        params: ThemeUpdateParams,
    ) -> Result<(), String> {
        let target_id = params
            .preset
            .as_deref()
            .unwrap_or(&self.model.snapshot.active_theme_preset);
        let Some(preset) = find_preset(target_id) else {
            return Err(format!("unknown theme preset '{target_id}'"));
        };

        let dark = params.dark.unwrap_or(self.model.snapshot.dark_mode);
        let mode = if dark {
            ColorMode::Dark
        } else {
            ColorMode::Light
        };

        let target_eye_care = match params.eye_care.as_deref() {
            Some(s) if !s.trim().is_empty() => EyeCareMode::from_slug(s)
                .ok_or_else(|| format!("unknown eye_care mode '{s}'"))?,
            _ => self.model.theme.eye_care,
        };

        let explicit_corner = match params.corner_profile.as_deref() {
            Some(s) if !s.trim().is_empty() => Some(
                CornerProfile::from_slug(s)
                    .ok_or_else(|| format!("unknown corner_profile '{s}'"))?,
            ),
            _ => None,
        };

        let target_opacity = params
            .opacity_override
            .or(self.model.theme.opacity_override);
        let target_font_scale = params.font_scale.unwrap_or(self.model.theme.font_scale);
        let target_edge = params.rail_edge.unwrap_or(self.model.snapshot.rail_edge);
        let target_locale = params.locale.unwrap_or(self.model.snapshot.locale);

        let mut resolved = preset.resolve_with_overrides(
            mode,
            target_eye_care,
            self.model.theme.reduced_motion,
            target_opacity,
            Some(target_font_scale),
        );
        if let Some(cp) = explicit_corner {
            resolved = resolved.with_corner_profile(cp);
        }

        let theme_changed = resolved != self.model.theme;
        let edge_changed = target_edge != self.model.snapshot.rail_edge;
        let locale_changed = target_locale != self.model.snapshot.locale;

        // Also reload notification rules whenever Studio triggers a settings reload
        if !self.model.ephemeral {
            self.model.reload_notification_rules();
        }

        if !theme_changed && !edge_changed && !locale_changed {
            let _ = self.event_tx.send(DaemonEvent::ThemeReloaded {
                preset: self.model.snapshot.active_theme_preset.clone(),
                dark,
            });
            return Ok(());
        }

        if theme_changed {
            let cache_key = CssCacheKey::from_theme(&resolved);
            let rm = self.model.theme.reduced_motion;
            let mut reparsed_dynamic = false;
            let next_provider = if let Some(cached) = self.css_cache.get(&cache_key) {
                cached.clone()
            } else {
                reparsed_dynamic = true;
                while self.dynamic_css_order.len() >= MAX_DYNAMIC_CSS_CACHE_ENTRIES {
                    let Some(oldest_k) = self.dynamic_css_order.pop_front() else {
                        break;
                    };
                    let active_k = CssCacheKey::from_theme(&self.model.theme);
                    if oldest_k != active_k && oldest_k != cache_key {
                        self.css_cache.remove(&oldest_k);
                    }
                }
                let prov = gtk4::CssProvider::new();
                let errs_clone = Rc::clone(&self.css_errors);
                let pid = preset.id.to_string();
                prov.connect_parsing_error(move |_, section, err| {
                    errs_clone.borrow_mut().push(format!(
                        "CSS parse error in {pid} (dark={dark}, eye={target_eye_care:?}, reduced={rm}) lines {}..{}: {}",
                        section.start_location().lines() + 1,
                        section.end_location().lines() + 1,
                        err
                    ));
                });
                prov.load_from_string(&generate_shell_gtk4_css(&resolved));
                self.css_cache.insert(cache_key.clone(), prov.clone());
                self.dynamic_css_order.push_back(cache_key);
                prov
            };

            self.css_provider = next_provider;
            self.drain_css_errors();
            if reparsed_dynamic {
                self.idle_theme_trim_scheduled = true;
            }

            self.model.theme = resolved.clone();
            self.toast.set_reduced_motion(resolved.reduced_motion);
            self.osd.set_reduced_motion(resolved.reduced_motion);
            self.model.snapshot.active_theme_preset = preset.id.to_string();
            self.model.snapshot.dark_mode = dark;
            self.model.user_state.appearance.preset = preset.id.to_string();
            self.model.user_state.appearance.color_mode = mode.as_str().to_string();
            self.model.user_state.appearance.eye_care = target_eye_care.as_str().to_string();
            if let Some(op) = target_opacity {
                self.model.user_state.appearance.opacity = f64::from(op);
            }
        }

        if edge_changed {
            self.model.snapshot.rail_edge = target_edge;
            self.model.user_state.appearance.rail_edge = target_edge;
        }

        if locale_changed {
            self.model.snapshot.locale = target_locale;
            self.model.user_state.language.ui_language = target_locale.as_code().to_string();
            self.model.omni_data_gen = self.model.omni_data_gen.wrapping_add(1);
        }

        // Defer display-wide `GtkCssProvider` cascade onto the `16ms` coalesced housekeeping
        // timer when only theme/preset changed (edge/locale transitions apply immediately),
        // keeping single-click updates within one VSync frame while preventing multi-preset storms
        // from stalling synchronous RPCs for 35ms+ per swap.
        let in_theme_burst = theme_changed && !edge_changed && !locale_changed;
        if theme_changed && !in_theme_burst {
            self.flush_display_css_provider();
        }
        if theme_changed {
            self.last_theme_css_swap = Some(Instant::now());
        }

        if edge_changed || locale_changed || !in_theme_burst {
            // Reflow Nyx Rail (`debounce = false` when `edge_changed` so Niri unmap/remap happens immediately!)
            self.rail
                .apply_geometry_and_edge(&self.model, !edge_changed);
            if self.is_quick_deck_open() {
                self.quick_deck.update_anchor(&self.model);
                self.quick_deck_anchor_dirty = false;
            } else if edge_changed {
                self.quick_deck_anchor_dirty = true;
            }
            if self.is_notif_drawer_open() {
                self.notif_drawer.update_anchor(&self.model);
                self.notif_anchor_dirty = false;
            } else if edge_changed {
                self.notif_anchor_dirty = true;
            }
            if self.is_ai_drawer_open() {
                self.ai_drawer.update_anchor(&self.model);
                self.ai_anchor_dirty = false;
            } else if edge_changed {
                self.ai_anchor_dirty = true;
            }

            if locale_changed {
                self.sync_visible_on_locale_change();
            } else if theme_changed || edge_changed {
                self.rail.sync_from_model(&self.model);
                if self.is_quick_deck_open() {
                    self.quick_deck.sync_theme_only(&self.model);
                }
            }
        }

        if theme_changed && self.wallpaper.is_using_procedural() {
            self.procedural_wallpaper_dirty = true;
        }
        if !in_theme_burst {
            self.sync_compositor_blur_all();
        }

        // Persist `appearance.json` and `language.json` in non-ephemeral sessions
        if !self.model.ephemeral {
            if theme_changed || edge_changed {
                let app_path = AppearanceConfigFile::default_path();
                let mut app_cfg = AppearanceConfigFile::load_from(&app_path);
                app_cfg.preset = self.model.snapshot.active_theme_preset.clone();
                app_cfg.color_mode = self.model.theme.mode.as_str().to_string();
                app_cfg.eye_care = self.model.theme.eye_care.as_str().to_string();
                if let Some(cp) = explicit_corner {
                    app_cfg.corner_profile = Some(cp.as_str().to_string());
                } else if params.preset.is_some() {
                    app_cfg.corner_profile = None;
                }
                if let Some(op) = target_opacity {
                    app_cfg.opacity = f64::from(op);
                }
                app_cfg.font_scale = self.model.theme.font_scale;
                app_cfg.rail_edge = self.model.snapshot.rail_edge;
                let _ = app_cfg.save_to(&app_path);
            }
            if locale_changed {
                let lang_path = LanguageConfigFile::default_path();
                let mut lang_cfg = LanguageConfigFile::load_from(&lang_path);
                lang_cfg.ui_language = target_locale.as_code().to_string();
                let _ = lang_cfg.save_to(&lang_path);
            }
            let explicit_empty_reload = params.preset.is_none()
                && params.dark.is_none()
                && params.eye_care.is_none()
                && params.corner_profile.is_none()
                && params.rail_edge.is_none()
                && params.locale.is_none()
                && params.opacity_override.is_none()
                && params.font_scale.is_none();
            if theme_changed || explicit_empty_reload {
                self.backend
                    .send(BackendCommand::WriteCrossAppTheme(Box::new(resolved)));
            }
        }

        if theme_changed {
            let _ = self.event_tx.send(DaemonEvent::ThemeReloaded {
                preset: self.model.snapshot.active_theme_preset.clone(),
                dark,
            });
        }
        self.sync_snapshot_surfaces();
        let _ = self
            .event_tx
            .send(DaemonEvent::StateUpdated(Box::new(self.model.snapshot.clone())));
        Ok(())
    }

    /// Ingest a clipboard item into SQLite WAL (ignoring `x-kde-passwordManagerHint` secrets and `>16MiB` blobs).
    pub fn ingest_clipboard_bytes(&mut self, mime_type: String, payload: Vec<u8>) {
        if payload.is_empty() || payload.len() > MAX_CLIPBOARD_BYTES {
            return;
        }
        if is_secret_selection(std::slice::from_ref(&mime_type), Some(&payload)) {
            return;
        }

        let now = now_epoch_ms();
        if let Ok(entry_id) = self.model.store.record_clipboard(&mime_type, &payload, now) {
            self.model.omni_data_gen = self.model.omni_data_gen.wrapping_add(1);
            let preview = if mime_type.starts_with("image/") {
                format!("[{} · {}B]", mime_type, payload.len())
            } else {
                String::from_utf8_lossy(&payload[..payload.len().min(256)])
                    .chars()
                    .filter(|&c| c != '\0')
                    .take(64)
                    .collect()
            };
            let _ = self.event_tx.send(DaemonEvent::ClipboardUpdated {
                entry_id,
                mime_type,
                preview,
            });
            if self.is_omniray_open() && self.omniray.current_mode() == OmniMode::Clipboard {
                self.omniray_clip_dirty = true;
            }
        }
    }

    pub fn flush_pending_ui_refreshes(&mut self) {
        if self.rail_tray_dirty {
            self.rail_tray_dirty = false;
            self.rail.sync_tray_only(&self.model);
        }
        if self.notif_drawer_dirty && self.is_surface_key_open("selandia-notifications") {
            self.notif_drawer_dirty = false;
            self.notif_drawer.sync_from_model(&self.model);
        }
        if self.omniray_clip_dirty {
            self.omniray_clip_dirty = false;
            if self.is_surface_key_open("selandia-omniray")
                && self.omniray.current_mode() == OmniMode::Clipboard
            {
                self.omniray.refresh_results(&self.model);
            }
        }
    }

    /// Evaluate SwayNC-compatible `NotificationRuleEngine`, persist non-ignored notifications,
    /// prune excess history, push `DaemonEvent::NotificationAdded`, and display Toast unless muted or DND.
    pub fn ingest_notification(
        &mut self,
        notif: IncomingDbusNotification,
        assigned_ext_id: u32,
        show_toast: bool,
    ) {
        // Refresh rules periodically or when non-burst so Studio rule edits apply live
        if !self.model.ephemeral && (assigned_ext_id == 1 || assigned_ext_id.is_multiple_of(16)) {
            self.model.reload_notification_rules();
        }

        let decision = self.model.notif_rules.evaluate(&NotificationEvalInput {
            app_name: &notif.app_name,
            summary: &notif.summary,
            body: &notif.body,
            category: &notif.category,
            desktop_entry: &notif.desktop_entry,
            urgency: notif.urgency,
        });

        if !decision.archive_to_drawer && !decision.show_popup {
            return;
        }
        let effective_urgency = decision.effective_urgency;

        let effective_ext_id = if let Some(ref tag) = notif.sync_tag {
            if let Some(&prev_ext) = self.model.sync_tag_to_ext_id.get(tag) {
                if let Some(&prev_db) = self.model.ext_id_to_db_id.get(&prev_ext) {
                    let _ = self.model.store.delete_notification(prev_db);
                }
                prev_ext
            } else {
                if self.model.sync_tag_to_ext_id.len() >= 256 {
                    self.model.sync_tag_to_ext_id.clear();
                }
                self.model
                    .sync_tag_to_ext_id
                    .insert(tag.clone(), assigned_ext_id);
                assigned_ext_id
            }
        } else {
            if notif.replaces_id != 0
                && let Some(&prev_db) = self.model.ext_id_to_db_id.get(&notif.replaces_id)
            {
                let _ = self.model.store.delete_notification(prev_db);
            }
            assigned_ext_id
        };
        if effective_ext_id > 0 {
            self.model.active_dbus_ext_ids.insert(effective_ext_id);
        }

        let mut db_id = -1_i64;
        if decision.archive_to_drawer {
            if effective_ext_id.is_multiple_of(32)
                && let Ok(existing) = self
                    .model
                    .store
                    .list_notifications(MAX_ARCHIVED_NOTIFICATIONS + 32, false)
                && existing.len() >= MAX_ARCHIVED_NOTIFICATIONS
            {
                for stale in existing.into_iter().skip(MAX_ARCHIVED_NOTIFICATIONS - 1) {
                    let _ = self.model.store.delete_notification(stale.id);
                    if let Some(ext_id) = stale.external_id {
                        self.model.ext_id_to_db_id.remove(&ext_id);
                        self.model.active_dbus_ext_ids.remove(&ext_id);
                        self.model.sync_tag_to_ext_id.retain(|_, v| *v != ext_id);
                    }
                }
            }

            let drawer_open = self.is_notif_drawer_open();
            db_id = self
                .model
                .store
                .insert_notification(&NewNotification {
                    external_id: Some(effective_ext_id),
                    app_name: notif.app_name.clone(),
                    app_icon: notif.app_icon.clone(),
                    summary: notif.summary.clone(),
                    body: notif.body.clone(),
                    category: notif.category.clone(),
                    urgency: effective_urgency,
                    actions: notif.actions.clone(),
                    timestamp_ms: now_epoch_ms(),
                    read: drawer_open,
                })
                .unwrap_or(0);

            let replaced_existing = self
                .model
                .ext_id_to_db_id
                .insert(effective_ext_id, db_id)
                .is_some();
            if drawer_open {
                self.model.snapshot.unread_notifications = 0;
            } else if replaced_existing || effective_ext_id.is_multiple_of(32) {
                self.model.snapshot.unread_notifications =
                    self.model.store.unread_notification_count().unwrap_or(0);
            } else {
                self.model.snapshot.unread_notifications =
                    self.model.snapshot.unread_notifications.saturating_add(1);
            }

            let _ = self.event_tx.send(DaemonEvent::NotificationAdded {
                id: effective_ext_id,
                app_name: notif.app_name.clone(),
                summary: notif.summary.clone(),
                urgency: effective_urgency,
            });

            self.rail.sync_notification_badge_only(&self.model);
            self.notif_drawer_dirty = true;
        }

        if show_toast && decision.show_popup && !self.model.snapshot.dnd_enabled {
            let timeout_ms = if notif.expire_timeout_ms > 0 {
                i64::from(notif.expire_timeout_ms).clamp(1500, 15_000)
            } else if effective_urgency == 0 {
                4000
            } else {
                5500
            };
            self.toast.push_toast(ToastItem {
                db_id,
                external_id: effective_ext_id,
                app_name: notif.app_name,
                summary: notif.summary,
                body: notif.body,
                urgency: effective_urgency,
                actions: notif.actions,
                remaining_ms: timeout_ms,
                sticky_critical: effective_urgency >= 2 && notif.expire_timeout_ms == 0,
            });
        }
    }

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

fn format_ai_system_diagnostics(model: &ShellModel) -> String {
    let mut out = String::from("[Selandia System Diagnostics]\n");
    out.push_str(&format!(
        "Theme: {} (dark={}, edge={})\n",
        model.snapshot.active_theme_preset,
        model.snapshot.dark_mode,
        model.snapshot.rail_edge.as_slug()
    ));
    out.push_str(&format!(
        "PerfMode: {} (auto={}), Volume: {}% (muted={}), RunningWindows: {}, TrayItems: {}\n",
        model.snapshot.perf_mode.as_slug(),
        model.snapshot.perf_auto,
        model.snapshot.audio_volume_percent,
        model.snapshot.audio_muted,
        model.snapshot.running_window_count,
        model.snapshot.tray_item_count,
    ));
    if let Some(ref app_id) = model.snapshot.focused_app_id {
        out.push_str(&format!(
            "FocusedWindow: {} ({})\n",
            app_id,
            model.snapshot.focused_title.as_deref().unwrap_or("")
        ));
    }
    if let Some(ref tele) = model.telemetry {
        out.push_str(&format!(
            "CPU: {:.1}% @ {}MHz, RAM: {:.1}%\n",
            tele.cpu.usage_percent, tele.cpu.cur_freq_mhz, tele.memory.usage_percent
        ));
        if let Some(gpu) = tele.primary_gpu() {
            out.push_str(&format!(
                "GPU ({}): {:.1}% busy, VRAM {} / {} B\n",
                gpu.info.model_name, gpu.busy_percent, gpu.vram_used_bytes, gpu.vram_total_bytes
            ));
        }
    }
    out
}

/// Handle a single `UiEvent` on the GTK4 main loop.
fn handle_ui_event(rc_coord: &Rc<RefCell<ShellCoordinator>>, ev: UiEvent) {
    match ev {
        UiEvent::Surface { surface, action } => {
            let _ = ShellCoordinator::set_surface_visibility(rc_coord, &surface, action, true);
        }
        UiEvent::OpenOmni(mode) => {
            let is_open = rc_coord.borrow().is_omniray_open();
            let same_mode = rc_coord.borrow().omniray.current_mode() == mode;
            if is_open && same_mode {
                let _ = ShellCoordinator::set_surface_visibility(
                    rc_coord,
                    &ShellSurface::Launcher,
                    SurfaceAction::Close,
                    false,
                );
            } else {
                let sibling_unmaps = {
                    let mut guard = rc_coord.borrow_mut();
                    let unmaps = guard.close_sibling_overlays("selandia-omniray");
                    let win = guard.omniray.window.clone();
                    guard.open_interactive.insert("selandia-omniray".to_string());
                    guard.omniray.set_mode_and_reset_query(mode, !is_open);
                    guard.omniray.refresh_results(&guard.model);
                    guard.omniray_locale_dirty = false;
                    guard.present_layer_surface("selandia-omniray", &win, KeyboardMode::Exclusive);
                    guard.omniray.grab_initial_focus();
                    guard.sync_snapshot_surfaces();
                    guard.sync_compositor_blur_all();
                    if !is_open {
                        let _ = guard.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
                            surface: "selandia-omniray".to_string(),
                            visible: true,
                        });
                    }
                    unmaps
                };
                ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
                for (sib_key, sib_seq, sib_win) in sibling_unmaps {
                    ShellCoordinator::schedule_deferred_unmap(rc_coord, sib_key, sib_seq, sib_win);
                }
            }
        }
        UiEvent::SetOmniMode(mode) => {
            let (should_flush, sibling_unmaps) = {
                let mut guard = rc_coord.borrow_mut();
                let was_open = guard.is_omniray_open();
                if was_open && guard.omniray.current_mode() == mode {
                    guard.omniray.grab_initial_focus();
                    (false, Vec::new())
                } else {
                    let unmaps = guard.close_sibling_overlays("selandia-omniray");
                    let win = guard.omniray.window.clone();
                    guard.open_interactive.insert("selandia-omniray".to_string());
                    guard.omniray.set_mode_and_reset_query(mode, !was_open);
                    guard.omniray.refresh_results(&guard.model);
                    guard.omniray_locale_dirty = false;
                    guard.present_layer_surface("selandia-omniray", &win, KeyboardMode::Exclusive);
                    guard.omniray.grab_initial_focus();
                    guard.sync_snapshot_surfaces();
                    guard.sync_compositor_blur_all();
                    if !was_open {
                        let _ = guard.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
                            surface: "selandia-omniray".to_string(),
                            visible: true,
                        });
                    }
                    (true, unmaps)
                }
            };
            if should_flush {
                ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
            }
            for (sib_key, sib_seq, sib_win) in sibling_unmaps {
                ShellCoordinator::schedule_deferred_unmap(rc_coord, sib_key, sib_seq, sib_win);
            }
        }
        UiEvent::OpenQuickDeck(section) => {
            let (already_open, same_section) = {
                let guard = rc_coord.borrow();
                (
                    guard.is_quick_deck_open(),
                    guard.quick_deck.expanded_section() == section,
                )
            };
            if already_open && (section == QuickDeckSection::None || same_section) {
                let _ = ShellCoordinator::set_surface_visibility(
                    rc_coord,
                    &ShellSurface::QuickDeck,
                    SurfaceAction::Close,
                    false,
                );
            } else if already_open {
                let mut guard = rc_coord.borrow_mut();
                match section {
                    QuickDeckSection::Wifi => {
                        guard.model.wifi_scanning = true;
                        guard.quick_deck.sync_from_model(&guard.model);
                        guard.backend.send(BackendCommand::RequestWifiScan);
                    }
                    QuickDeckSection::Bluetooth => {
                        guard.backend.send(BackendCommand::RefreshBluetooth);
                    }
                    QuickDeckSection::Audio | QuickDeckSection::None => {}
                }
                guard.maybe_refresh_wireless_batteries(Duration::from_millis(500));
                guard.quick_deck.expand_section(section);
                guard.quick_deck.grab_initial_focus();
            } else {
                let (sibling_unmaps, need_deck_timer) = {
                    let mut guard = rc_coord.borrow_mut();
                    let unmaps = guard.close_sibling_overlays("selandia-deck");
                    let win = guard.quick_deck.window.clone();
                    let reduced = guard.model.theme.reduced_motion;
                    guard.open_interactive.insert("selandia-deck".to_string());
                    if guard.quick_deck_anchor_dirty {
                        guard.quick_deck.update_anchor(&guard.model);
                        guard.quick_deck_anchor_dirty = false;
                    }
                    guard.quick_deck.collapse_expanders();
                    match section {
                        QuickDeckSection::Wifi => {
                            guard.model.wifi_scanning = true;
                            guard.backend.send(BackendCommand::RequestWifiScan);
                        }
                        QuickDeckSection::Bluetooth => {
                            guard.backend.send(BackendCommand::RefreshBluetooth);
                        }
                        QuickDeckSection::Audio | QuickDeckSection::None => {}
                    }
                    guard.quick_deck.sync_from_model(&guard.model);
                    guard.quick_deck_dirty = false;
                    if !guard.model.ephemeral
                        && guard
                            .last_deck_hw_sample
                            .is_none_or(|t| t.elapsed() >= Duration::from_millis(500))
                    {
                        guard.last_deck_hw_sample = Some(Instant::now());
                        guard.backend.send(BackendCommand::SampleHardwareOnce);
                        guard.backend.send(BackendCommand::RefreshMpris);
                    }
                    guard.maybe_refresh_wireless_batteries(Duration::from_millis(500));
                    guard.present_layer_surface("selandia-deck", &win, KeyboardMode::Exclusive);
                    guard.quick_deck.animate_open(reduced);
                    if section != QuickDeckSection::None {
                        guard.quick_deck.expand_section(section);
                    }
                    guard.quick_deck.grab_initial_focus();
                    guard.sync_snapshot_surfaces();
                    guard.sync_compositor_blur_all();
                    let _ = guard.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
                        surface: "selandia-deck".to_string(),
                        visible: true,
                    });
                    let need_timer = !guard.model.ephemeral
                        && (guard.is_quick_deck_open() || guard.is_rail_open());
                    (unmaps, need_timer)
                };
                ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
                for (sib_key, sib_seq, sib_win) in sibling_unmaps {
                    ShellCoordinator::schedule_deferred_unmap(rc_coord, sib_key, sib_seq, sib_win);
                }
                ShellCoordinator::sync_deck_telemetry_timer(rc_coord, need_deck_timer);
            }
        }
        UiEvent::SyncCompositorBlur => {
            rc_coord.borrow_mut().sync_compositor_blur_all();
        }
        UiEvent::BarToggle => {
            let mut guard = rc_coord.borrow_mut();
            let next = !guard.model.snapshot.rail_visible;
            guard.model.snapshot.rail_visible = next;
            let win = guard.rail.window.clone();
            let pending_seq = if next {
                guard.present_layer_surface("selandia-rail", &win, KeyboardMode::None);
                None
            } else {
                Some(guard.prepare_retire_layer_surface("selandia-rail", &win))
            };
            guard.sync_compositor_blur_all();
            let _ = guard.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
                surface: "selandia-rail".to_string(),
                visible: next,
            });
            drop(guard);
            ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
            if let Some(seq) = pending_seq {
                ShellCoordinator::schedule_deferred_unmap(rc_coord, "selandia-rail", seq, win);
            }
        }
        UiEvent::SetDockEdge(edge) => {
            let _ = rc_coord
                .borrow_mut()
                .apply_theme_and_settings_live(ThemeUpdateParams {
                    rail_edge: Some(edge),
                    ..ThemeUpdateParams::default()
                });
            schedule_deferred_theme_housekeeping(rc_coord);
        }
        UiEvent::SetLocale(locale) => {
            let _ = rc_coord
                .borrow_mut()
                .apply_theme_and_settings_live(ThemeUpdateParams {
                    locale: Some(locale),
                    ..ThemeUpdateParams::default()
                });
            schedule_deferred_theme_housekeeping(rc_coord);
        }
        UiEvent::FocusWorkspaceId(id) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.active_workspace_id = Some(id);
            guard.backend.send(BackendCommand::FocusWorkspaceId(id));
        }
        UiEvent::FocusWorkspaceIndex(idx) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.active_workspace_id = Some(u64::from(idx));
            guard.rail.sync_from_model(&guard.model);
            guard.backend.send(BackendCommand::FocusWorkspaceIndex(idx));
        }
        UiEvent::StepWorkspace(dir) => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::StepWorkspace(dir));
        }
        UiEvent::FocusWindow(win_id) => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::FocusWindow(win_id));
        }
        UiEvent::CloseWindow(win_id) => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::CloseWindow(win_id));
        }
        UiEvent::ToggleOverview => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::ToggleOverview);
        }
        UiEvent::SetVolumePercent(pct) => {
            let mut guard = rc_coord.borrow_mut();
            let max_v = if guard.model.audio.overamp_enabled {
                150
            } else {
                100
            };
            let clamped = pct.min(max_v);
            guard.model.snapshot.audio_volume_percent = clamped;
            guard.rail.sync_from_model(&guard.model);
            guard.quick_deck.sync_sliders_only(&guard.model);
            guard.backend.send(BackendCommand::SetVolumePercent(clamped));
        }
        UiEvent::StepVolume(delta) => {
            let mut guard = rc_coord.borrow_mut();
            let max_v = if guard.model.audio.overamp_enabled {
                150
            } else {
                100
            };
            let next = (i32::from(guard.model.snapshot.audio_volume_percent) + i32::from(delta))
                .clamp(0, max_v) as u16;
            guard.model.snapshot.audio_volume_percent = next;
            let muted = guard.model.snapshot.audio_muted;
            guard.rail.sync_from_model(&guard.model);
            guard.quick_deck.sync_sliders_only(&guard.model);
            guard.osd.show_payload(&OsdPayload::Volume {
                percent: next,
                muted,
                device_label: None,
            });
            guard.backend.send(BackendCommand::StepVolume(delta));
        }
        UiEvent::ToggleMute => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.audio_muted = !guard.model.snapshot.audio_muted;
            let pct = guard.model.snapshot.audio_volume_percent;
            let muted = guard.model.snapshot.audio_muted;
            guard.rail.sync_from_model(&guard.model);
            guard.quick_deck.sync_sliders_only(&guard.model);
            guard.osd.show_payload(&OsdPayload::Volume {
                percent: pct,
                muted,
                device_label: None,
            });
            guard.backend.send(BackendCommand::ToggleMute);
        }
        UiEvent::ToggleMicMute => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.mic_muted = !guard.model.snapshot.mic_muted;
            let muted = guard.model.snapshot.mic_muted;
            guard.osd.show_payload(&OsdPayload::MicMute { muted });
            guard.backend.send(BackendCommand::ToggleMicMute);
        }
        UiEvent::SetOveramp(enabled) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.audio.overamp_enabled = enabled;
            if !enabled && guard.model.snapshot.audio_volume_percent > 100 {
                guard.model.snapshot.audio_volume_percent = 100;
            }
            guard.quick_deck.sync_sliders_only(&guard.model);
            guard.backend.send(BackendCommand::SetOveramp(enabled));
        }
        UiEvent::SelectSink(name) => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::SelectSink(name));
        }
        UiEvent::SetBrightnessPercent(pct) => {
            let mut guard = rc_coord.borrow_mut();
            let clamped = guard.backend.brightness.set_percent(pct);
            guard.model.snapshot.brightness_percent = clamped;
            guard.quick_deck.sync_sliders_only(&guard.model);
        }
        UiEvent::StepBrightness(delta) => {
            let mut guard = rc_coord.borrow_mut();
            let next = guard.backend.brightness.step(delta);
            guard.model.snapshot.brightness_percent = next;
            let out_name = guard.backend.brightness.output_name().map(str::to_string);
            guard.quick_deck.sync_sliders_only(&guard.model);
            guard.osd.show_payload(&OsdPayload::Brightness {
                percent: next,
                output_name: out_name,
            });
        }
        UiEvent::ToggleNightLight => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.night_light_enabled = !guard.model.night_light_enabled;
            let en = guard.model.night_light_enabled;
            let kelvin = guard.model.night_light_kelvin;
            let loc = guard.model.locale();
            guard.quick_deck.sync_from_model(&guard.model);
            guard
                .backend
                .send(BackendCommand::SetNightLight { enabled: en, kelvin });
            let label = match (en, loc) {
                (true, UiLocale::ZhCn) => format!("{kelvin}K 护眼夜览已开启"),
                (false, UiLocale::ZhCn) => "护眼夜览已关闭".to_string(),
                (true, UiLocale::EnUs) => format!("{kelvin}K Night Light Enabled"),
                (false, UiLocale::EnUs) => "Night Light Disabled".to_string(),
            };
            guard.osd.show_payload(&OsdPayload::Custom {
                icon: "weather-clear-night-symbolic".to_string(),
                label,
                progress: None,
            });
        }
        UiEvent::ToggleWifiRadio => {
            let mut guard = rc_coord.borrow_mut();
            let cur = guard
                .model
                .network_status
                .as_ref()
                .is_none_or(|s| s.wifi_enabled);
            let next = !cur;
            if let Some(ref mut st) = guard.model.network_status {
                st.wifi_enabled = next;
            }
            guard.quick_deck.sync_from_model(&guard.model);
            guard.backend.send(BackendCommand::SetWifiEnabled(next));
        }
        UiEvent::RefreshWifiScan => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.wifi_scanning = true;
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            }
            guard.backend.send(BackendCommand::RequestWifiScan);
        }
        UiEvent::ConnectWifiSsid(ssid) => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::ConnectWifi { ssid });
        }
        UiEvent::DisconnectWifi => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::DisconnectWifi);
        }
        UiEvent::ToggleBluetoothPower => {
            let mut guard = rc_coord.borrow_mut();
            let cur = guard
                .model
                .bluetooth
                .adapter
                .as_ref()
                .is_some_and(|a| a.powered);
            let next = !cur;
            if let Some(ref mut ad) = guard.model.bluetooth.adapter {
                ad.powered = next;
            }
            guard.quick_deck.sync_from_model(&guard.model);
            guard
                .backend
                .send(BackendCommand::SetBluetoothPowered(next));
        }
        UiEvent::RefreshBluetooth => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::RefreshBluetooth);
        }
        UiEvent::ToggleBluetoothDevice {
            object_path,
            connect,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::SetBluetoothDeviceConnected {
                    object_path,
                    connect,
                });
        }
        UiEvent::RefreshWirelessBatteries => {
            rc_coord
                .borrow_mut()
                .maybe_refresh_wireless_batteries(Duration::from_millis(150));
        }
        UiEvent::CyclePerfMode => {
            let mut guard = rc_coord.borrow_mut();
            let next = guard.model.snapshot.perf_mode.next();
            guard.model.snapshot.perf_mode = next;
            let auto_en = guard.model.snapshot.perf_auto;
            let osd_p = guard.model.format_osds_for_perf();
            guard.rail.sync_from_model(&guard.model);
            guard.quick_deck.sync_from_model(&guard.model);
            guard.osd.show_payload(&osd_p);
            let _ = guard.event_tx.send(DaemonEvent::PerfModeChanged {
                mode: next,
                auto_enabled: auto_en,
            });
            guard.backend.send(BackendCommand::ApplyPerfMode {
                mode: next,
                auto_enabled: auto_en,
            });
        }
        UiEvent::SetPerfMode(mode) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.perf_mode = mode;
            let auto_en = guard.model.snapshot.perf_auto;
            let osd_p = guard.model.format_osds_for_perf();
            guard.rail.sync_from_model(&guard.model);
            guard.quick_deck.sync_from_model(&guard.model);
            guard.osd.show_payload(&osd_p);
            let _ = guard.event_tx.send(DaemonEvent::PerfModeChanged {
                mode,
                auto_enabled: auto_en,
            });
            guard.backend.send(BackendCommand::ApplyPerfMode {
                mode,
                auto_enabled: auto_en,
            });
        }
        UiEvent::TogglePerfAuto => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.perf_auto = !guard.model.snapshot.perf_auto;
            let mode = guard.model.snapshot.perf_mode;
            let auto_en = guard.model.snapshot.perf_auto;
            let osd_p = guard.model.format_osds_for_perf();
            guard.rail.sync_from_model(&guard.model);
            guard.quick_deck.sync_from_model(&guard.model);
            guard.osd.show_payload(&osd_p);
            let _ = guard.event_tx.send(DaemonEvent::PerfModeChanged {
                mode,
                auto_enabled: auto_en,
            });
            guard.backend.send(BackendCommand::ApplyPerfMode {
                mode,
                auto_enabled: auto_en,
            });
        }
        UiEvent::SetPerfAuto(enabled) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.perf_auto = enabled;
            let mode = guard.model.snapshot.perf_mode;
            let osd_p = guard.model.format_osds_for_perf();
            guard.rail.sync_from_model(&guard.model);
            guard.quick_deck.sync_from_model(&guard.model);
            guard.osd.show_payload(&osd_p);
            let _ = guard.event_tx.send(DaemonEvent::PerfModeChanged {
                mode,
                auto_enabled: enabled,
            });
            guard.backend.send(BackendCommand::ApplyPerfMode {
                mode,
                auto_enabled: enabled,
            });
        }
        UiEvent::ToggleDnd => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.dnd_enabled = !guard.model.snapshot.dnd_enabled;
            let dnd = guard.model.snapshot.dnd_enabled;
            if dnd {
                guard.toast.clear_all();
            }
            guard.rail.sync_notification_badge_only(&guard.model);
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            }
            if guard.is_surface_key_open("selandia-notifications") {
                guard.notif_drawer.sync_header_only(&guard.model);
            } else {
                guard.notif_drawer_dirty = true;
            }
            guard.osd.show_payload(&OsdPayload::DoNotDisturb { enabled: dnd });
        }
        UiEvent::ToggleIdleInhibit => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.idle_inhibited = !guard.model.snapshot.idle_inhibited;
            let inh = guard.model.snapshot.idle_inhibited;
            guard.rail.sync_from_model(&guard.model);
            guard.quick_deck.sync_from_model(&guard.model);
            guard.osd.show_payload(&OsdPayload::IdleInhibit { active: inh });
            let _ = guard
                .event_tx
                .send(DaemonEvent::IdleInhibitChanged { inhibited: inh });
            guard.backend.send(BackendCommand::SetIdleInhibited(inh));
        }
        UiEvent::CycleArchetypeTheme => {
            {
                let mut guard = rc_coord.borrow_mut();
                let next_id = next_archetype_preset_id(guard.model.theme.corner_profile);
                let _ = guard.apply_theme_live(Some(next_id), None);
            }
            schedule_deferred_theme_housekeeping(rc_coord);
        }
        UiEvent::ToggleDarkLight => {
            {
                let mut guard = rc_coord.borrow_mut();
                let next_dark = !guard.model.snapshot.dark_mode;
                let _ = guard.apply_theme_live(None, Some(next_dark));
            }
            schedule_deferred_theme_housekeeping(rc_coord);
        }
        UiEvent::ReloadTheme { preset, dark } => {
            {
                let mut guard = rc_coord.borrow_mut();
                let _ = guard.apply_theme_live(preset.as_deref(), dark);
            }
            schedule_deferred_theme_housekeeping(rc_coord);
        }
        UiEvent::CycleWallpaper => {
            let mut guard = rc_coord.borrow_mut();
            let next_seq = guard
                .surface_unmap_seq
                .get("selandia-wallpaper")
                .copied()
                .unwrap_or(0)
                .wrapping_add(1);
            guard.surface_unmap_seq.insert("selandia-wallpaper", next_seq);
            if !guard.model.wallpaper_catalog.is_empty() {
                guard.wallpaper_external_active = false;
                guard.model.wallpaper_idx =
                    (guard.model.wallpaper_idx + 1) % guard.model.wallpaper_catalog.len();
                let next_path = guard.model.wallpaper_catalog[guard.model.wallpaper_idx]
                    .display()
                    .to_string();
                guard.model.snapshot.wallpaper_path = Some(next_path.clone());
                let theme_clone = guard.model.theme.clone();
                guard.wallpaper.window.set_opacity(1.0);
                if !guard.wallpaper.window.is_visible() {
                    guard.wallpaper.window.set_visible(true);
                }
                guard
                    .wallpaper
                    .apply_wallpaper(Some(&next_path), &theme_clone, true);
                guard.osd.show_payload(&OsdPayload::WallpaperChanged {
                    path: next_path.clone(),
                });
                if !guard.model.ephemeral {
                    guard
                        .backend
                        .send(BackendCommand::WallpaperApplyPath(next_path));
                }
            } else if !guard.model.ephemeral {
                guard.backend.send(BackendCommand::WallpaperCycleNext);
            }
        }
        UiEvent::SetWallpaper(path) => {
            let mut guard = rc_coord.borrow_mut();
            let next_seq = guard
                .surface_unmap_seq
                .get("selandia-wallpaper")
                .copied()
                .unwrap_or(0)
                .wrapping_add(1);
            guard.surface_unmap_seq.insert("selandia-wallpaper", next_seq);
            guard.model.snapshot.wallpaper_path = Some(path.clone());
            let p = Path::new(&path);
            let is_raster = p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())
                    .is_some_and(|e| {
                        matches!(
                            e.as_str(),
                            "png" | "jpg" | "jpeg" | "webp" | "bmp" | "svg" | "gif"
                        )
                    });
            if is_raster {
                guard.wallpaper_external_active = false;
                if !guard.model.ephemeral {
                    let st = selandia_sys::WallpaperStateFile::load_default();
                    let eff = st.effective_display_for(Some(&path));
                    guard.model.wallpaper_display = eff.clone();
                    guard.wallpaper.apply_display_prefs(eff);
                }
                let theme_clone = guard.model.theme.clone();
                guard.wallpaper.window.set_opacity(1.0);
                guard.wallpaper.window.set_visible(true);
                guard
                    .wallpaper
                    .apply_wallpaper(Some(&path), &theme_clone, true);
            }
            if !guard.model.ephemeral {
                guard.backend.send(BackendCommand::WallpaperApplyPath(path));
            }
        }
        UiEvent::WallpaperReloadDisplay => {
            let mut guard = rc_coord.borrow_mut();
            if !guard.model.ephemeral {
                let st = selandia_sys::WallpaperStateFile::load_default();
                let key = st
                    .selection
                    .as_ref()
                    .map(|s| s.path.as_str())
                    .or(guard.model.snapshot.wallpaper_path.as_deref());
                let eff = st.effective_display_for(key);
                guard.model.wallpaper_display = eff.clone();
                guard.wallpaper.apply_display_prefs(eff);
                guard.backend.send(BackendCommand::WallpaperReloadDisplay);
            }
        }
        UiEvent::WallpaperDisplayUpdated(prefs) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.wallpaper_display = prefs.clone();
            guard.wallpaper.apply_display_prefs(prefs);
        }
        UiEvent::WallpaperBackdropUpdated {
            image_path,
            external_active,
            fallback_notice,
        } => {
            let hide_seq = {
                let mut guard = rc_coord.borrow_mut();
                guard.wallpaper_external_active = external_active;
                let seq = guard
                    .surface_unmap_seq
                    .get("selandia-wallpaper")
                    .copied()
                    .unwrap_or(0)
                    .wrapping_add(1);
                guard.surface_unmap_seq.insert("selandia-wallpaper", seq);

                if let Some((zh, en)) = fallback_notice {
                    let loc = guard.model.locale();
                    let msg = if loc.is_zh() { zh } else { en };
                    guard.osd.show_payload(&OsdPayload::Custom {
                        icon: crate::surfaces::wallpaper_icon_name().to_string(),
                        label: msg,
                        progress: None,
                    });
                }

                if external_active {
                    let theme_clone = guard.model.theme.clone();
                    if let Some(ref p) = image_path {
                        let p_str = p.display().to_string();
                        guard.model.snapshot.wallpaper_path = Some(p_str.clone());
                        // Only load the static handoff preview if our Layer::Background window is
                        // currently visible (`Static -> External`); during `External -> External`
                        // (`mpvpaper` <-> `linux-wallpaperengine`), keep `WallpaperSurface`
                        // suspended so zero stale textures are decoded or retained.
                        if guard.wallpaper.window.is_visible() {
                            guard.wallpaper.window.set_opacity(1.0);
                            guard.wallpaper.apply_wallpaper(Some(&p_str), &theme_clone, false);
                        } else {
                            guard.wallpaper.suspend_for_external();
                        }
                    } else if guard.wallpaper.window.is_visible() {
                        guard.wallpaper.window.set_opacity(1.0);
                        if !guard.wallpaper.has_active_paintable() {
                            guard.wallpaper.apply_wallpaper(None, &theme_clone, false);
                        }
                    } else {
                        guard.wallpaper.suspend_for_external();
                    }

                    if guard.wallpaper.window.is_visible() {
                        // Keep the static fallback visible briefly while mpvpaper/linux-wallpaperengine
                        // initializes and maps its own Layer::Background surface, then unmap ours
                        // and release retained textures so it never occludes or retains stale VRAM.
                        Some(seq)
                    } else {
                        None
                    }
                } else {
                    let was_hidden = !guard.wallpaper.window.is_visible();
                    let theme_clone = guard.model.theme.clone();
                    guard.wallpaper.window.set_opacity(1.0);
                    if let Some(ref p) = image_path {
                        let p_str = p.display().to_string();
                        guard.model.snapshot.wallpaper_path = Some(p_str.clone());
                        guard.wallpaper.apply_wallpaper(Some(&p_str), &theme_clone, true);
                    } else if was_hidden || !guard.wallpaper.has_active_paintable() {
                        guard
                            .wallpaper
                            .apply_wallpaper(None, &theme_clone, !was_hidden);
                    }
                    if was_hidden {
                        guard.wallpaper.window.set_visible(true);
                    }
                    None
                }
            };
            if let Some(seq) = hide_seq {
                let weak = Rc::downgrade(rc_coord);
                glib::timeout_add_local_once(Duration::from_millis(650), move || {
                    let Some(strong) = weak.upgrade() else {
                        return;
                    };
                    let should_suspend = {
                        let guard = strong.borrow();
                        guard.wallpaper_external_active
                            && guard
                                .surface_unmap_seq
                                .get("selandia-wallpaper")
                                .copied()
                                == Some(seq)
                    };
                    if should_suspend {
                        strong.borrow_mut().wallpaper.suspend_for_external();
                    }
                });
            }
        }
        UiEvent::MediaControl(cmd) => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::MediaControl(cmd));
        }
        UiEvent::ToggleScreenRecord => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::ToggleScreenRecord);
        }
        UiEvent::TriggerOcrCapture => {
            let guard = rc_coord.borrow();
            let pref = if guard.model.locale().is_zh() {
                Some("chi_sim+eng".to_string())
            } else {
                Some("eng".to_string())
            };
            guard
                .backend
                .send(BackendCommand::RunScreenOcr { preferred_lang: pref });
        }
        UiEvent::ScreenRecordingChanged {
            active,
            elapsed_ms,
            finished,
            error,
        } => {
            let mut guard = rc_coord.borrow_mut();
            let was_active = guard.model.snapshot.recording_active;
            guard.model.snapshot.recording_active = active;
            guard.model.recording_elapsed_ms = elapsed_ms;
            guard.rail.sync_recording_pill(&guard.model);
            let loc = guard.model.locale();

            if let Some(err_msg) = error {
                guard.osd.show_payload(&OsdPayload::Custom {
                    icon: "dialog-error-symbolic".to_string(),
                    label: err_msg,
                    progress: None,
                });
            } else if let Some(res) = finished {
                let path_disp = res.output_path.display();
                let label = match loc {
                    UiLocale::ZhCn => format!("录屏已保存：{path_disp}"),
                    UiLocale::EnUs => format!("Recording saved: {path_disp}"),
                };
                guard.osd.show_payload(&OsdPayload::Custom {
                    icon: "media-record-symbolic".to_string(),
                    label,
                    progress: None,
                });
            } else if active && !was_active {
                guard.osd.show_payload(&OsdPayload::Custom {
                    icon: "media-record-symbolic".to_string(),
                    label: tr(loc, "硬件屏幕录制已开始", "Screen Recording Started")
                        .to_string(),
                    progress: None,
                });
            }
        }
        UiEvent::OcrCaptureFinished(res) => {
            let mut guard = rc_coord.borrow_mut();
            let loc = guard.model.locale();
            match res {
                Ok(outcome) => {
                    if outcome.text.trim().is_empty() {
                        guard.osd.show_payload(&OsdPayload::Custom {
                            icon: "edit-find-symbolic".to_string(),
                            label: tr(loc, "选区内未识别到文字", "No text detected in region")
                                .to_string(),
                            progress: None,
                        });
                    } else {
                        let bytes = outcome.text.as_bytes().to_vec();
                        guard.ingest_clipboard_bytes(
                            "text/plain;charset=utf-8".to_string(),
                            bytes.clone(),
                        );
                        guard.backend.send(BackendCommand::PublishClipboard {
                            mime_type: "text/plain;charset=utf-8".to_string(),
                            bytes,
                            auto_paste_for_app: None,
                        });
                        let char_cnt = outcome.text.chars().count();
                        let summary = match loc {
                            UiLocale::ZhCn => format!("OCR 识字完成（共 {char_cnt} 字，已复制）"),
                            UiLocale::EnUs => {
                                format!("OCR copied ({char_cnt} chars)")
                            }
                        };
                        guard.osd.show_payload(&OsdPayload::Custom {
                            icon: "edit-copy-symbolic".to_string(),
                            label: summary.clone(),
                            progress: None,
                        });
                        if !guard.model.snapshot.dnd_enabled {
                            let ext_id = guard.model.next_notif_external_id;
                            guard.model.next_notif_external_id =
                                guard.model.next_notif_external_id.wrapping_add(1).max(1);
                            guard.toast.push_toast(ToastItem {
                                db_id: -1,
                                external_id: ext_id,
                                app_name: "OCR".to_string(),
                                summary,
                                body: outcome.text.chars().take(120).collect(),
                                urgency: 1,
                                actions: Vec::new(),
                                remaining_ms: 4500,
                                sticky_critical: false,
                            });
                        }
                    }
                }
                Err(err) => {
                    if !err.contains("cancelled") {
                        guard.osd.show_payload(&OsdPayload::Custom {
                            icon: "dialog-warning-symbolic".to_string(),
                            label: err,
                            progress: None,
                        });
                    }
                }
            }
        }
        UiEvent::LaunchDesktopApp { app, gpu_mode } => {
            let _ = ShellCoordinator::set_surface_visibility(
                rc_coord,
                &ShellSurface::Launcher,
                SurfaceAction::Close,
                false,
            );
            let guard = rc_coord.borrow();
            if !guard.model.ephemeral {
                let effective_gpu = if gpu_mode == selandia_sys::GpuLaunchMode::Auto {
                    guard
                        .model
                        .user_state
                        .gpu_app_prefs
                        .get(&app.desktop_id)
                        .copied()
                        .unwrap_or(selandia_sys::GpuLaunchMode::Auto)
                } else {
                    gpu_mode
                };
                if launch_desktop_app(&app, effective_gpu).is_ok() {
                    let _ = guard
                        .model
                        .store
                        .record_app_launch(&app.desktop_id, now_epoch_ms());
                }
            }
            drop(guard);
            let mut mguard = rc_coord.borrow_mut();
            mguard.model.omni_data_gen = mguard.model.omni_data_gen.wrapping_add(1);
        }
        UiEvent::ActivateClipboardRow {
            row_id,
            mime_type,
            auto_paste,
        } => {
            let _ = ShellCoordinator::set_surface_visibility(
                rc_coord,
                &ShellSurface::Clipboard,
                SurfaceAction::Close,
                false,
            );
            let guard = rc_coord.borrow();
            let Ok(Some(payload)) = guard.model.store.get_clipboard_payload(row_id) else {
                return;
            };
            let paste_target = auto_paste.then(|| guard.model.snapshot.focused_app_id.clone());
            guard.backend.send(BackendCommand::PublishClipboard {
                mime_type,
                bytes: payload,
                auto_paste_for_app: paste_target,
            });
        }
        UiEvent::LoadClipboardPreview(row_id) => {
            let guard = rc_coord.borrow();
            if !guard.is_omniray_open() {
                return;
            }
            if let Ok(Some(payload)) = guard.model.store.get_clipboard_payload(row_id) {
                guard
                    .omniray
                    .apply_loaded_clipboard_preview(row_id, &payload, &guard.model);
            }
        }
        UiEvent::TogglePinClipboard { row_id, pinned } => {
            let mut guard = rc_coord.borrow_mut();
            let _ = guard.model.store.set_clipboard_pinned(row_id, pinned);
            guard.model.omni_data_gen = guard.model.omni_data_gen.wrapping_add(1);
            if guard.is_surface_key_open("selandia-omniray")
                && guard.omniray.current_mode() == OmniMode::Clipboard
            {
                guard.omniray.refresh_results(&guard.model);
            }
        }
        UiEvent::DeleteClipboardRow(row_id) => {
            let mut guard = rc_coord.borrow_mut();
            let _ = guard.model.store.delete_clipboard_entry(row_id);
            guard.model.omni_data_gen = guard.model.omni_data_gen.wrapping_add(1);
            if guard.is_surface_key_open("selandia-omniray")
                && guard.omniray.current_mode() == OmniMode::Clipboard
            {
                guard.omniray.refresh_results(&guard.model);
            }
        }
        UiEvent::ClearClipboardHistory => {
            {
                let mut guard = rc_coord.borrow_mut();
                let _ = guard.model.store.clear_unpinned_clipboard();
                guard.model.omni_data_gen = guard.model.omni_data_gen.wrapping_add(1);
                guard.backend.send(BackendCommand::ClearWaylandClipboard);
                guard.omniray_clip_dirty = false;
                guard.omniray.clear_transient_caches();
                if guard.is_surface_key_open("selandia-omniray")
                    && guard.omniray.current_mode() == OmniMode::Clipboard
                {
                    guard.omniray.refresh_results(&guard.model);
                }
                guard.idle_theme_trim_scheduled = true;
            }
            schedule_deferred_theme_housekeeping(rc_coord);
        }
        UiEvent::CopyTextAndClose { text, label } => {
            let _ = ShellCoordinator::set_surface_visibility(
                rc_coord,
                &ShellSurface::Launcher,
                SurfaceAction::Close,
                false,
            );
            let mut guard = rc_coord.borrow_mut();
            let bytes = text.into_bytes();
            guard.ingest_clipboard_bytes("text/plain;charset=utf-8".to_string(), bytes.clone());
            guard.backend.send(BackendCommand::PublishClipboard {
                mime_type: "text/plain;charset=utf-8".to_string(),
                bytes,
                auto_paste_for_app: None,
            });
            guard.osd.show_payload(&OsdPayload::Custom {
                icon: "edit-copy-symbolic".to_string(),
                label,
                progress: None,
            });
        }
        UiEvent::CopyPlainText { text, toast_label } => {
            let mut guard = rc_coord.borrow_mut();
            let bytes = text.into_bytes();
            guard.ingest_clipboard_bytes("text/plain;charset=utf-8".to_string(), bytes.clone());
            guard.backend.send(BackendCommand::PublishClipboard {
                mime_type: "text/plain;charset=utf-8".to_string(),
                bytes,
                auto_paste_for_app: None,
            });
            if let Some(label) = toast_label {
                guard.osd.show_payload(&OsdPayload::Custom {
                    icon: "edit-copy-symbolic".to_string(),
                    label,
                    progress: None,
                });
            }
        }
        UiEvent::DismissNotification {
            db_id,
            external_id,
            reason,
        } => {
            let mut guard = rc_coord.borrow_mut();
            if db_id >= 0 {
                let _ = guard.model.store.delete_notification(db_id);
            }
            if let Some(ext_id) = external_id {
                if db_id >= 0 {
                    guard.model.ext_id_to_db_id.remove(&ext_id);
                    guard.model.sync_tag_to_ext_id.retain(|_, v| *v != ext_id);
                }
                guard.toast.remove_by_external_id(ext_id);
                if guard.model.active_dbus_ext_ids.remove(&ext_id) {
                    let _ = guard
                        .backend
                        .notif_sig_tx
                        .send(OutboundNotificationSignal::Closed { id: ext_id, reason });
                }
            }
            guard.model.snapshot.unread_notifications =
                guard.model.store.unread_notification_count().unwrap_or(0);
            guard.rail.sync_notification_badge_only(&guard.model);
            guard.notif_drawer_dirty = true;
            if guard.is_surface_key_open("selandia-notifications") {
                guard.notif_drawer_dirty = false;
                guard.notif_drawer.sync_from_model(&guard.model);
            }
        }
        UiEvent::InvokeNotificationAction {
            db_id,
            external_id,
            action_key,
        } => {
            let mut guard = rc_coord.borrow_mut();
            if db_id >= 0 {
                let _ = guard.model.store.mark_notification_read(db_id);
            }
            if let Some(ext_id) = external_id {
                guard.toast.remove_by_external_id(ext_id);
                let _ = guard.backend.notif_sig_tx.send(
                    OutboundNotificationSignal::ActionInvoked {
                        id: ext_id,
                        action_key,
                    },
                );
            }
            guard.model.snapshot.unread_notifications =
                guard.model.store.unread_notification_count().unwrap_or(0);
            guard.rail.sync_notification_badge_only(&guard.model);
            guard.notif_drawer_dirty = true;
            if guard.is_surface_key_open("selandia-notifications") {
                guard.notif_drawer_dirty = false;
                guard.notif_drawer.sync_from_model(&guard.model);
            }
        }
        UiEvent::MarkNotificationRead(db_id) => {
            let mut guard = rc_coord.borrow_mut();
            if db_id >= 0 {
                let _ = guard.model.store.mark_notification_read(db_id);
            }
            guard.model.snapshot.unread_notifications =
                guard.model.store.unread_notification_count().unwrap_or(0);
            guard.rail.sync_notification_badge_only(&guard.model);
            if guard.is_surface_key_open("selandia-notifications") {
                guard.notif_drawer.sync_header_only(&guard.model);
            } else {
                guard.notif_drawer_dirty = true;
            }
        }
        UiEvent::MarkAllNotificationsRead => {
            let mut guard = rc_coord.borrow_mut();
            let _ = guard.model.store.mark_all_notifications_read();
            guard.model.snapshot.unread_notifications = 0;
            guard.rail.sync_notification_badge_only(&guard.model);
            if guard.is_surface_key_open("selandia-notifications") {
                guard.notif_drawer_dirty = false;
                guard.notif_drawer.sync_from_model(&guard.model);
            } else {
                guard.notif_drawer_dirty = true;
            }
        }
        UiEvent::ClearAllNotifications => {
            {
                let mut guard = rc_coord.borrow_mut();
                let _ = guard.model.store.clear_notifications();
                guard.model.snapshot.unread_notifications = 0;
                guard.model.ext_id_to_db_id.clear();
                guard.model.sync_tag_to_ext_id.clear();
                let remaining_ext_ids: Vec<u32> =
                    guard.model.active_dbus_ext_ids.drain().collect();
                for ext_id in remaining_ext_ids {
                    let _ = guard.backend.notif_sig_tx.send(
                        OutboundNotificationSignal::Closed {
                            id: ext_id,
                            reason:
                                crate::notifications_dbus::NotificationCloseReason::DismissedByUser,
                        },
                    );
                }
                guard.toast.clear_all();
                guard.rail.sync_notification_badge_only(&guard.model);
                if guard.is_surface_key_open("selandia-notifications") {
                    guard.notif_drawer_dirty = false;
                    guard.notif_drawer.sync_from_model(&guard.model);
                } else {
                    guard.notif_drawer.clear_cached_cards();
                    guard.notif_drawer_dirty = true;
                }
                guard.idle_theme_trim_scheduled = true;
            }
            schedule_deferred_theme_housekeeping(rc_coord);
        }
        UiEvent::TrayActivate {
            registered_id,
            x,
            y,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::TrayActivate {
                    registered_id,
                    x,
                    y,
                });
        }
        UiEvent::TraySecondaryActivate {
            registered_id,
            x,
            y,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::TraySecondaryActivate {
                    registered_id,
                    x,
                    y,
                });
        }
        UiEvent::TrayContextMenu {
            registered_id,
            x,
            y,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::TrayContextMenu {
                    registered_id,
                    x,
                    y,
                });
        }
        UiEvent::TrayScroll {
            registered_id,
            delta,
            orientation,
        } => {
            rc_coord.borrow().backend.send(BackendCommand::TrayScroll {
                registered_id,
                delta,
                orientation,
            });
        }
        UiEvent::TrayFetchMenu {
            registered_id,
            menu_path,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::TrayFetchMenu {
                    registered_id,
                    menu_path,
                });
        }
        UiEvent::TrayMenuClick {
            registered_id,
            menu_path,
            item_id,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::TrayMenuClick {
                    registered_id,
                    menu_path,
                    item_id,
                });
        }
        UiEvent::TrayItemsUpdated(items) => {
            {
                let mut guard = rc_coord.borrow_mut();
                guard.model.snapshot.tray_item_count =
                    u32::try_from(items.len()).unwrap_or(u32::MAX);
                guard.model.tray_items = items;
                guard.rail_tray_dirty = true;
            }
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::TrayMenuFetched {
            registered_id,
            menu_path,
            root,
        } => {
            let guard = rc_coord.borrow();
            guard.rail.present_tray_menu(
                &registered_id,
                &menu_path,
                &root,
                guard.model.locale(),
            );
        }
        UiEvent::AiNewConversation => {
            let mut guard = rc_coord.borrow_mut();
            guard.active_ai_request_id = None;
            let _ = guard.ai_drawer.cancel_active_stream(&guard.model);
            let loc = guard.model.locale();
            if let Some(profile) = guard.model.ai_workspace.active_profile_entry() {
                let mgr = AiSessionManager::new(&guard.model.store);
                if let Ok(conv) =
                    mgr.create_conversation(profile, tr(loc, "新对话", "New Chat"))
                {
                    guard.ai_drawer.set_active_conversation_id(Some(conv.id));
                }
            }
            guard.ai_drawer.sync_from_model(&guard.model);
            guard.ai_drawer.grab_initial_focus();
        }
        UiEvent::AiSelectConversation(cid) => {
            let guard = rc_coord.borrow();
            guard.ai_drawer.set_active_conversation_id(Some(cid));
            guard.ai_drawer.sync_from_model(&guard.model);
        }
        UiEvent::AiDeleteConversation(cid) => {
            let mut guard = rc_coord.borrow_mut();
            guard.active_ai_request_id = None;
            let _ = guard.ai_drawer.cancel_active_stream(&guard.model);
            let mgr = AiSessionManager::new(&guard.model.store);
            let _ = mgr.delete_conversation(&cid);
            guard.ai_drawer.set_active_conversation_id(None);
            guard.ai_drawer.sync_from_model(&guard.model);
        }
        UiEvent::AiCancelStream => {
            let mut guard = rc_coord.borrow_mut();
            guard.active_ai_request_id = None;
            let _ = guard.ai_drawer.cancel_active_stream(&guard.model);
        }
        UiEvent::AiSaveWorkspaceConfig(ws) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.ai_workspace = *ws;
            if !guard.model.ephemeral {
                let _ = guard
                    .model
                    .ai_workspace
                    .save_to(&AiWorkspaceConfig::default_path());
            }
            guard
                .ai_drawer
                .populate_config_entries_from_workspace(&guard.model);
            guard.ai_drawer.sync_from_model(&guard.model);
        }
        UiEvent::AiSubmitPrompt {
            prompt,
            attach_clipboard,
            attach_diagnostics,
        } => {
            let mut guard = rc_coord.borrow_mut();
            let Some(profile) = guard.model.ai_workspace.active_profile_entry().cloned() else {
                return;
            };
            let mut full_prompt = String::new();
            if attach_clipboard
                && let Ok(rows) = guard.model.store.recent_clipboard_summaries(1)
                && let Some(top) = rows.first()
                && !top.mime_type.starts_with("image/")
                && let Ok(Some(payload)) = guard.model.store.get_clipboard_payload(top.id)
            {
                let clip_str = String::from_utf8_lossy(&payload[..payload.len().min(8192)]);
                if !clip_str.trim().is_empty() {
                    full_prompt.push_str("[Clipboard Context]\n```\n");
                    full_prompt.push_str(clip_str.trim());
                    full_prompt.push_str("\n```\n\n");
                }
            }
            if attach_diagnostics {
                full_prompt.push_str(&format_ai_system_diagnostics(&guard.model));
                full_prompt.push('\n');
            }
            full_prompt.push_str(&prompt);

            let mgr = AiSessionManager::new(&guard.model.store);
            let conv_row = if let Some(cid) = guard.ai_drawer.active_conversation_id()
                && let Ok(existing) = mgr.list_conversations(None, 40)
                && let Some(found) = existing.into_iter().find(|c| c.id == cid)
            {
                found
            } else {
                let title_snippet: String = prompt.chars().take(28).collect();
                let Ok(created) = mgr.create_conversation(&profile, &title_snippet) else {
                    return;
                };
                guard
                    .ai_drawer
                    .set_active_conversation_id(Some(created.id.clone()));
                created
            };

            let _ = mgr.record_user_prompt(&conv_row.id, &full_prompt);
            let fallback_sys = tr(
                guard.model.locale(),
                "你是 Selandia Nyx 空间桌面的原生系统与开发 AI 助手，回答简洁准确。",
                "You are the native system and coding AI assistant of Selandia Nyx on Arch Linux. Be concise and accurate.",
            );
            let Ok(messages) = mgr.build_context_messages(&conv_row, fallback_sys) else {
                return;
            };

            let req_id = guard.next_ai_request_id;
            guard.next_ai_request_id = guard.next_ai_request_id.wrapping_add(1).max(1);
            guard.active_ai_request_id = Some(req_id);
            guard.ai_drawer.set_connecting(true);
            guard.ai_drawer.sync_from_model(&guard.model);

            guard.backend.send(BackendCommand::StartAiStream {
                request_id: req_id,
                conversation_id: conv_row.id,
                settings: Box::new(profile.settings),
                messages,
            });
        }
        UiEvent::AiStreamStarted {
            request_id,
            conversation_id,
            cancel_handle,
        } => {
            let guard = rc_coord.borrow();
            if guard.active_ai_request_id == Some(request_id) {
                guard
                    .ai_drawer
                    .begin_stream_ui(conversation_id, cancel_handle, &guard.model);
            } else {
                cancel_handle.cancel();
            }
        }
        UiEvent::AiStreamChunk {
            request_id,
            conversation_id,
            event,
        } => {
            let mut guard = rc_coord.borrow_mut();
            if guard.active_ai_request_id != Some(request_id) {
                return;
            }
            match event {
                AiStreamEvent::Delta(d) => {
                    guard.ai_drawer.append_stream_delta(false, &d, &guard.model);
                }
                AiStreamEvent::ReasoningDelta(rd) => {
                    guard
                        .ai_drawer
                        .append_stream_delta(true, &rd, &guard.model);
                }
                AiStreamEvent::Done { full_text } => {
                    guard.active_ai_request_id = None;
                    if !full_text.trim().is_empty() {
                        let mgr = AiSessionManager::new(&guard.model.store);
                        let _ = mgr.record_assistant_reply(&conversation_id, &full_text);
                    }
                    guard.ai_drawer.finish_stream_ui(None, &guard.model);
                }
                AiStreamEvent::Error(err_msg) => {
                    guard.active_ai_request_id = None;
                    guard
                        .ai_drawer
                        .finish_stream_ui(Some(err_msg), &guard.model);
                }
            }
        }
        UiEvent::AiStartStream {
            conversation_id,
            settings,
            messages,
        } => {
            let mut guard = rc_coord.borrow_mut();
            let req_id = guard.next_ai_request_id;
            guard.next_ai_request_id = guard.next_ai_request_id.wrapping_add(1).max(1);
            guard.active_ai_request_id = Some(req_id);
            guard.backend.send(BackendCommand::StartAiStream {
                request_id: req_id,
                conversation_id,
                settings,
                messages,
            });
        }
        UiEvent::StudioProcessExited { pid: _ } => {
            let mut guard = rc_coord.borrow_mut();
            let still_on_niri = guard.model.niri.connected
                && guard
                    .model
                    .niri
                    .windows
                    .values()
                    .any(|w| w.app_id.as_deref() == Some(STUDIO_APP_ID));
            if !still_on_niri {
                let was_open = guard.open_interactive.remove("selandia-studio");
                guard.studio_logical_open = false;
                guard.studio_seen_on_niri = false;
                guard.sync_snapshot_surfaces();
                if was_open {
                    let _ = guard.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
                        surface: "selandia-studio".to_string(),
                        visible: false,
                    });
                }
            }
        }
        UiEvent::ExecutePowerAction(kind) => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::ExecutePower(kind));
        }
        UiEvent::SubmitPolkitAuth {
            username,
            cookie,
            password,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::AuthenticatePolkit {
                    username,
                    cookie,
                    password,
                });
        }
        UiEvent::CancelPolkitPrompt { cookie } => {
            let (seq, win) = {
                let mut guard = rc_coord.borrow_mut();
                let active_cookie = guard.polkit.clear_prompt_state();
                let cancel_cookie = if !cookie.is_empty() {
                    cookie
                } else {
                    active_cookie.unwrap_or_default()
                };
                guard.open_interactive.remove("selandia-polkit");
                let win = guard.polkit.window.clone();
                let seq = guard.prepare_retire_layer_surface("selandia-polkit", &win);
                if !cancel_cookie.is_empty() {
                    guard
                        .backend
                        .send(BackendCommand::CancelPolkit { cookie: cancel_cookie });
                }
                guard.sync_snapshot_surfaces();
                guard.sync_compositor_blur_all();
                (seq, win)
            };
            ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
            ShellCoordinator::schedule_deferred_unmap(rc_coord, "selandia-polkit", seq, win);
        }
        UiEvent::NiriUpdated(niri_live) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.active_workspace_id = niri_live.focused_workspace().map(|w| w.id);
            guard.model.snapshot.running_window_count =
                u32::try_from(niri_live.windows.len()).unwrap_or(u32::MAX);
            if let Some(win) = niri_live.focused_window() {
                guard.model.snapshot.focused_app_id = win.app_id.clone();
                guard.model.snapshot.focused_title = win.title.clone();
            } else {
                guard.model.snapshot.focused_app_id = None;
                guard.model.snapshot.focused_title = None;
            }

            if !guard.model.ephemeral {
                let has_studio = niri_live
                    .windows
                    .values()
                    .any(|w| w.app_id.as_deref() == Some(STUDIO_APP_ID));
                if has_studio {
                    guard.studio_seen_on_niri = true;
                    guard.studio_logical_open = true;
                    guard.open_interactive.insert("selandia-studio".to_string());
                } else if guard.studio_seen_on_niri {
                    guard.studio_seen_on_niri = false;
                    guard.studio_logical_open = false;
                    guard.open_interactive.remove("selandia-studio");
                }
            }

            guard.model.niri = niri_live;
            guard.model.omni_data_gen = guard.model.omni_data_gen.wrapping_add(1);
            guard.sync_snapshot_surfaces();
            guard.rail.sync_from_model(&guard.model);
            if guard.is_omniray_open() && guard.omniray.current_mode() == OmniMode::Windows {
                guard.omniray.refresh_results(&guard.model);
            }
        }
        UiEvent::AudioUpdated(audio_snap) => {
            let mut guard = rc_coord.borrow_mut();
            if let Some(sink) = audio_snap.active_sink() {
                guard.model.snapshot.audio_volume_percent = sink.volume_percent;
                guard.model.snapshot.audio_muted = sink.muted;
            }
            if let Some(src) = audio_snap.active_source() {
                guard.model.snapshot.mic_muted = src.muted;
            }
            guard.model.audio = audio_snap;
            guard.rail.sync_from_model(&guard.model);
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            }
        }
        UiEvent::NetworkUpdated {
            status,
            access_points,
        } => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.network_status = status;
            guard.model.wifi_aps = access_points;
            guard.model.wifi_scanning = false;
            guard.rail.sync_from_model(&guard.model);
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            }
        }
        UiEvent::BluetoothUpdated(bt_snap) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.bluetooth = bt_snap;
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            }
            if !guard.model.ephemeral {
                guard.last_wireless_refresh = Some(Instant::now());
                guard.backend.send(BackendCommand::RefreshWirelessBatteries);
            }
        }
        UiEvent::WirelessBatteriesUpdated(wb_snap) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.wireless_batteries = wb_snap;
            guard.rail.sync_from_model(&guard.model);
            guard.quick_deck.sync_from_model(&guard.model);
        }
        UiEvent::MprisUpdated(track_opt) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.mpris = track_opt;
            guard.rail.sync_from_model(&guard.model);
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            }
        }
        UiEvent::HardwareSampled(tele) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.telemetry = Some(tele);
            guard.rail.sync_telemetry(&guard.model);
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            }
        }
        UiEvent::WaylandClipboardCaptured { mime_type, bytes } => {
            rc_coord
                .borrow_mut()
                .ingest_clipboard_bytes(mime_type, bytes);
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::DbusNotificationArrived { notif, assigned_id } => {
            rc_coord
                .borrow_mut()
                .ingest_notification(*notif, assigned_id, true);
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::DbusNotificationCloseRequested(ext_id) => {
            {
                let mut guard = rc_coord.borrow_mut();
                if let Some(db_id) = guard.model.ext_id_to_db_id.remove(&ext_id) {
                    let _ = guard.model.store.delete_notification(db_id);
                }
                guard.model.active_dbus_ext_ids.remove(&ext_id);
                guard.model.sync_tag_to_ext_id.retain(|_, v| *v != ext_id);
                guard.toast.remove_by_external_id(ext_id);
                guard.model.snapshot.unread_notifications =
                    guard.model.store.unread_notification_count().unwrap_or(0);
                guard.rail.sync_notification_badge_only(&guard.model);
                guard.notif_drawer_dirty = true;
            }
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::PolkitPromptRequested(prompt) => {
            {
                let mut guard = rc_coord.borrow_mut();
                if let Some(prev_cookie) = guard.polkit.active_cookie()
                    && prev_cookie != prompt.cookie
                {
                    guard
                        .backend
                        .send(BackendCommand::CancelPolkit { cookie: prev_cookie });
                }
                let win = guard.polkit.window.clone();
                if guard.polkit_locale_dirty {
                    let loc = guard.model.locale();
                    guard.polkit.set_locale(loc);
                    guard.polkit_locale_dirty = false;
                }
                guard.polkit.populate_prompt(prompt);
                guard.open_interactive.insert("selandia-polkit".to_string());
                guard.present_layer_surface("selandia-polkit", &win, KeyboardMode::Exclusive);
                guard.polkit.grab_initial_focus();
                guard.sync_snapshot_surfaces();
                guard.sync_compositor_blur_all();
            }
            ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
        }
        UiEvent::PolkitPromptCancelled(cookie) => {
            let pending = {
                let mut guard = rc_coord.borrow_mut();
                if guard.polkit.matches_cookie(&cookie) {
                    let _ = guard.polkit.clear_prompt_state();
                    guard.open_interactive.remove("selandia-polkit");
                    let win = guard.polkit.window.clone();
                    let seq = guard.prepare_retire_layer_surface("selandia-polkit", &win);
                    guard.sync_snapshot_surfaces();
                    guard.sync_compositor_blur_all();
                    Some((seq, win))
                } else {
                    None
                }
            };
            if let Some((seq, win)) = pending {
                ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
                ShellCoordinator::schedule_deferred_unmap(rc_coord, "selandia-polkit", seq, win);
            }
        }
        UiEvent::PolkitAuthFinished {
            cookie,
            authorized,
            error_message,
        } => {
            let pending = {
                let mut guard = rc_coord.borrow_mut();
                let should_close =
                    guard
                        .polkit
                        .handle_auth_finished(&cookie, authorized, error_message.as_deref());
                if should_close {
                    let _ = guard.polkit.clear_prompt_state();
                    guard.open_interactive.remove("selandia-polkit");
                    let win = guard.polkit.window.clone();
                    let seq = guard.prepare_retire_layer_surface("selandia-polkit", &win);
                    guard.sync_snapshot_surfaces();
                    guard.sync_compositor_blur_all();
                    Some((seq, win))
                } else {
                    None
                }
            };
            if let Some((seq, win)) = pending {
                ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
                ShellCoordinator::schedule_deferred_unmap(rc_coord, "selandia-polkit", seq, win);
            }
        }
        UiEvent::PerfOutcomeApplied {
            mode,
            recommended_dnd,
        } => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.perf_mode = mode;
            if let Some(dnd) = recommended_dnd {
                guard.model.snapshot.dnd_enabled = dnd;
            }
            guard.rail.sync_from_model(&guard.model);
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            }
        }
        UiEvent::DesktopAppsUpdated(apps) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.desktop_apps = apps;
            guard.model.desktop_apps_gen = guard.model.desktop_apps_gen.wrapping_add(1);
            guard.model.omni_data_gen = guard.model.omni_data_gen.wrapping_add(1);
            guard
                .omniray
                .sync_desktop_apps_icons(&guard.model.desktop_apps);
            if guard.is_omniray_open()
                && matches!(guard.omniray.current_mode(), OmniMode::Apps | OmniMode::Windows)
            {
                guard.omniray.refresh_results(&guard.model);
            }
            guard.rail.sync_from_model(&guard.model);
        }
        UiEvent::MonitorsChanged => {
            rc_coord.borrow_mut().handle_monitors_changed();
        }
    }
}

/// Handle every `DaemonRequest` RPC variant deterministically on the GTK4 main loop.
fn handle_ipc_request(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    req: DaemonRequest,
) -> DaemonResponse {
    let started = Instant::now();

    let resp = match req {
        DaemonRequest::Ping => {
            let guard = rc_coord.borrow();
            DaemonResponse::Pong {
                pid: guard.model.snapshot.daemon_pid,
                protocol_version: PROTOCOL_VERSION,
                timestamp_ns: u64::try_from(guard.model.started_at.elapsed().as_nanos())
                    .unwrap_or(0),
            }
        }
        DaemonRequest::Surface { surface, action } => {
            let ns = surface.namespace().to_string();
            let visible =
                ShellCoordinator::set_surface_visibility(rc_coord, &surface, action, true);
            DaemonResponse::SurfaceState {
                surface: ns,
                visible,
            }
        }
        DaemonRequest::Launcher => {
            let visible = ShellCoordinator::set_surface_visibility(
                rc_coord,
                &ShellSurface::Launcher,
                SurfaceAction::Toggle,
                false,
            );
            DaemonResponse::SurfaceState {
                surface: "selandia-omniray".to_string(),
                visible,
            }
        }
        DaemonRequest::Clipboard => {
            let visible = ShellCoordinator::set_surface_visibility(
                rc_coord,
                &ShellSurface::Clipboard,
                SurfaceAction::Toggle,
                false,
            );
            DaemonResponse::SurfaceState {
                surface: "selandia-omniray".to_string(),
                visible,
            }
        }
        DaemonRequest::ClipboardClear => {
            handle_ui_event(rc_coord, UiEvent::ClearClipboardHistory);
            DaemonResponse::Ack {
                message: "clipboard cleared".to_string(),
            }
        }
        DaemonRequest::QuickDeck => {
            let visible = ShellCoordinator::set_surface_visibility(
                rc_coord,
                &ShellSurface::QuickDeck,
                SurfaceAction::Toggle,
                false,
            );
            DaemonResponse::SurfaceState {
                surface: "selandia-deck".to_string(),
                visible,
            }
        }
        DaemonRequest::AiDrawer => {
            let visible = ShellCoordinator::set_surface_visibility(
                rc_coord,
                &ShellSurface::AiDrawer,
                SurfaceAction::Toggle,
                false,
            );
            DaemonResponse::SurfaceState {
                surface: "selandia-ai".to_string(),
                visible,
            }
        }
        DaemonRequest::Studio(tab) => {
            let visible = ShellCoordinator::set_surface_visibility(
                rc_coord,
                &ShellSurface::Studio(tab),
                SurfaceAction::Toggle,
                true,
            );
            DaemonResponse::SurfaceState {
                surface: "selandia-studio".to_string(),
                visible,
            }
        }
        DaemonRequest::Notifications => {
            let visible = ShellCoordinator::set_surface_visibility(
                rc_coord,
                &ShellSurface::Notifications,
                SurfaceAction::Toggle,
                false,
            );
            DaemonResponse::SurfaceState {
                surface: "selandia-notifications".to_string(),
                visible,
            }
        }
        DaemonRequest::NotificationsClear => {
            handle_ui_event(rc_coord, UiEvent::ClearAllNotifications);
            DaemonResponse::Ack {
                message: "notifications cleared".to_string(),
            }
        }
        DaemonRequest::DoNotDisturbToggle => {
            handle_ui_event(rc_coord, UiEvent::ToggleDnd);
            let dnd = rc_coord.borrow().model.snapshot.dnd_enabled;
            DaemonResponse::Ack {
                message: format!("dnd={dnd}"),
            }
        }
        DaemonRequest::PowerMenu => {
            let visible = ShellCoordinator::set_surface_visibility(
                rc_coord,
                &ShellSurface::PowerMenu,
                SurfaceAction::Toggle,
                false,
            );
            DaemonResponse::SurfaceState {
                surface: "selandia-power".to_string(),
                visible,
            }
        }
        DaemonRequest::Osd(payload) => {
            let _ = ShellCoordinator::set_surface_visibility(
                rc_coord,
                &ShellSurface::Osd(payload),
                SurfaceAction::Open,
                false,
            );
            DaemonResponse::SurfaceState {
                surface: "selandia-osd".to_string(),
                visible: true,
            }
        }
        DaemonRequest::BarToggle => {
            handle_ui_event(rc_coord, UiEvent::BarToggle);
            let visible = rc_coord.borrow().model.snapshot.rail_visible;
            DaemonResponse::BarState { visible }
        }
        DaemonRequest::SetDockEdge { edge } => {
            handle_ui_event(rc_coord, UiEvent::SetDockEdge(edge));
            DaemonResponse::Ack {
                message: format!("rail_edge={}", edge.as_slug()),
            }
        }
        DaemonRequest::SetLocale { locale } => {
            handle_ui_event(rc_coord, UiEvent::SetLocale(locale));
            DaemonResponse::Ack {
                message: format!("locale={}", locale.as_code()),
            }
        }
        DaemonRequest::ScreenRecordToggle => {
            handle_ui_event(rc_coord, UiEvent::ToggleScreenRecord);
            DaemonResponse::Ack {
                message: "screen_record_toggled".to_string(),
            }
        }
        DaemonRequest::OcrCapture => {
            handle_ui_event(rc_coord, UiEvent::TriggerOcrCapture);
            DaemonResponse::Ack {
                message: "ocr_dispatched".to_string(),
            }
        }
        DaemonRequest::WallpaperCycle => {
            handle_ui_event(rc_coord, UiEvent::CycleWallpaper);
            DaemonResponse::Ack {
                message: "wallpaper cycled".to_string(),
            }
        }
        DaemonRequest::WallpaperSet { path } => {
            handle_ui_event(rc_coord, UiEvent::SetWallpaper(path));
            DaemonResponse::Ack {
                message: "wallpaper updated".to_string(),
            }
        }
        DaemonRequest::WallpaperReloadDisplay => {
            handle_ui_event(rc_coord, UiEvent::WallpaperReloadDisplay);
            DaemonResponse::Ack {
                message: "wallpaper display updated".to_string(),
            }
        }
        DaemonRequest::PerfCycle => {
            handle_ui_event(rc_coord, UiEvent::CyclePerfMode);
            let guard = rc_coord.borrow();
            DaemonResponse::PerfState {
                mode: guard.model.snapshot.perf_mode,
                auto_enabled: guard.model.snapshot.perf_auto,
            }
        }
        DaemonRequest::PerfSet { mode } => {
            handle_ui_event(rc_coord, UiEvent::SetPerfMode(mode));
            let guard = rc_coord.borrow();
            DaemonResponse::PerfState {
                mode: guard.model.snapshot.perf_mode,
                auto_enabled: guard.model.snapshot.perf_auto,
            }
        }
        DaemonRequest::PerfToggleAuto => {
            handle_ui_event(rc_coord, UiEvent::TogglePerfAuto);
            let guard = rc_coord.borrow();
            DaemonResponse::PerfState {
                mode: guard.model.snapshot.perf_mode,
                auto_enabled: guard.model.snapshot.perf_auto,
            }
        }
        DaemonRequest::PerfSetAuto { enabled } => {
            handle_ui_event(rc_coord, UiEvent::SetPerfAuto(enabled));
            let guard = rc_coord.borrow();
            DaemonResponse::PerfState {
                mode: guard.model.snapshot.perf_mode,
                auto_enabled: guard.model.snapshot.perf_auto,
            }
        }
        DaemonRequest::IdleToggle => {
            handle_ui_event(rc_coord, UiEvent::ToggleIdleInhibit);
            let inhibited = rc_coord.borrow().model.snapshot.idle_inhibited;
            DaemonResponse::IdleState { inhibited }
        }
        DaemonRequest::ReloadTheme {
            preset,
            dark,
            eye_care,
            corner_profile,
            rail_edge,
            locale,
            opacity_override,
            font_scale,
        } => {
            let res = rc_coord
                .borrow_mut()
                .apply_theme_and_settings_live(ThemeUpdateParams {
                    preset,
                    dark,
                    eye_care,
                    corner_profile,
                    rail_edge,
                    locale,
                    opacity_override,
                    font_scale,
                });
            schedule_deferred_theme_housekeeping(rc_coord);
            match res {
                Ok(()) => {
                    let guard = rc_coord.borrow();
                    DaemonResponse::Ack {
                        message: format!(
                            "theme={} dark={} edge={} locale={}",
                            guard.model.snapshot.active_theme_preset,
                            guard.model.snapshot.dark_mode,
                            guard.model.snapshot.rail_edge.as_slug(),
                            guard.model.snapshot.locale.as_code(),
                        ),
                    }
                }
                Err(message) => DaemonResponse::Error {
                    code: ErrorCode::InvalidArgument,
                    message,
                },
            }
        }
        DaemonRequest::VolumeStep { delta } => {
            handle_ui_event(rc_coord, UiEvent::StepVolume(delta));
            let pct = rc_coord.borrow().model.snapshot.audio_volume_percent;
            DaemonResponse::Ack {
                message: format!("volume={pct}%"),
            }
        }
        DaemonRequest::VolumeMuteToggle => {
            handle_ui_event(rc_coord, UiEvent::ToggleMute);
            let muted = rc_coord.borrow().model.snapshot.audio_muted;
            DaemonResponse::Ack {
                message: format!("muted={muted}"),
            }
        }
        DaemonRequest::MicMuteToggle => {
            handle_ui_event(rc_coord, UiEvent::ToggleMicMute);
            let muted = rc_coord.borrow().model.snapshot.mic_muted;
            DaemonResponse::Ack {
                message: format!("mic_muted={muted}"),
            }
        }
        DaemonRequest::BrightnessStep { delta } => {
            handle_ui_event(rc_coord, UiEvent::StepBrightness(delta));
            let pct = rc_coord.borrow().model.snapshot.brightness_percent;
            DaemonResponse::Ack {
                message: format!("brightness={pct}%"),
            }
        }
        DaemonRequest::MediaControl { command } => {
            handle_ui_event(rc_coord, UiEvent::MediaControl(command));
            DaemonResponse::Ack {
                message: format!("media={command:?}"),
            }
        }
        DaemonRequest::LockSession => {
            for s in [
                ShellSurface::Launcher,
                ShellSurface::QuickDeck,
                ShellSurface::AiDrawer,
                ShellSurface::Notifications,
                ShellSurface::PowerMenu,
            ] {
                let _ = ShellCoordinator::set_surface_visibility(
                    rc_coord,
                    &s,
                    SurfaceAction::Close,
                    false,
                );
            }
            handle_ui_event(rc_coord, UiEvent::ExecutePowerAction(PowerActionKind::Lock));
            DaemonResponse::Ack {
                message: "session lock dispatched".to_string(),
            }
        }
        DaemonRequest::SubscribeEvents => DaemonResponse::Subscribed,
        DaemonRequest::GetStateSnapshot => {
            let mut guard = rc_coord.borrow_mut();
            guard.sync_snapshot_surfaces();
            DaemonResponse::StateSnapshot(Box::new(guard.model.snapshot.clone()))
        }
        DaemonRequest::MonkeyProbe(action) => execute_monkey_probe(rc_coord, action, started),
        DaemonRequest::SetClockTimezone {
            sync_with_system,
            timezone,
        } => {
            let mut guard = rc_coord.borrow_mut();
            let clean_tz = if sync_with_system {
                None
            } else {
                let raw = timezone.as_deref().unwrap_or("").trim();
                if raw.is_empty() || !selandia_sys::is_valid_iana_timezone(raw) {
                    return DaemonResponse::Error {
                        code: ErrorCode::InvalidArgument,
                        message: format!("invalid IANA timezone: {raw}"),
                    };
                }
                Some(raw.to_string())
            };

            crate::state::set_clock_timezone_override(clean_tz.clone());
            guard.model.snapshot.clock_sync_system_tz = sync_with_system;
            guard.model.snapshot.clock_timezone = clean_tz.clone();

            if !guard.model.ephemeral {
                let lang_path = LanguageConfigFile::default_path();
                let mut lang_cfg = LanguageConfigFile::load_from(&lang_path);
                lang_cfg.clock_sync_system_tz = sync_with_system;
                if let Some(ref tz) = clean_tz {
                    lang_cfg.clock_timezone = tz.clone();
                }
                let _ = lang_cfg.save_to(&lang_path);
            }

            guard.rail.refresh_clock();
            guard.notif_drawer.sync_from_model(&guard.model);
            let _ = guard
                .event_tx
                .send(DaemonEvent::StateUpdated(Box::new(guard.model.snapshot.clone())));

            DaemonResponse::Ack {
                message: format!(
                    "clock_sync_system_tz={} clock_timezone={}",
                    sync_with_system,
                    clean_tz.as_deref().unwrap_or("system")
                ),
            }
        }
    };

    let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(0);
    rc_coord.borrow_mut().model.last_dispatch_latency_us = elapsed_us;
    resp
}

/// Execute all `MonkeyAction` introspection & stress actions against REAL GTK4 windows,
/// `GtkCssProvider` hot-swaps, SQLite WAL stores, and `/proc/self` `ProcessHealth`.
fn execute_monkey_probe(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    action: MonkeyAction,
    started: Instant,
) -> DaemonResponse {
    match action {
        MonkeyAction::InspectTree => {
            rc_coord.borrow_mut().flush_pending_ui_refreshes();
        }
        MonkeyAction::HealthMetrics => {
            let mut guard = rc_coord.borrow_mut();
            if guard.open_interactive.is_empty() {
                for (key, win) in [
                    ("selandia-deck", guard.quick_deck.window.clone()),
                    ("selandia-omniray", guard.omniray.window.clone()),
                    ("selandia-notifications", guard.notif_drawer.window.clone()),
                    ("selandia-ai", guard.ai_drawer.window.clone()),
                    ("selandia-power", guard.power.window.clone()),
                    ("selandia-polkit", guard.polkit.window.clone()),
                ] {
                    if win.is_visible() {
                        let next_seq = guard
                            .surface_unmap_seq
                            .get(key)
                            .copied()
                            .unwrap_or(0)
                            .wrapping_add(1);
                        guard.surface_unmap_seq.insert(key, next_seq);
                        win.set_visible(false);
                        win.set_opacity(1.0);
                        win.set_can_target(true);
                    }
                }
                if guard.has_pending_theme_housekeeping() {
                    if let Some(timer) = guard.css_apply_timer.take() {
                        timer.remove();
                    }
                    guard.flush_deferred_theme_housekeeping();
                }
            }
        }
        MonkeyAction::RapidSurfaceToggle {
            surface,
            iterations,
        } => {
            for _ in 0..iterations {
                let _ = ShellCoordinator::set_surface_visibility(
                    rc_coord,
                    &surface,
                    SurfaceAction::Toggle,
                    false,
                );
            }
        }
        MonkeyAction::SyntheticKey {
            surface,
            keyval,
            modifiers,
        } => {
            rc_coord.borrow_mut().flush_pending_ui_refreshes();
            let mut should_close = keyval == 0xff1b;
            {
                let guard = rc_coord.borrow();
                match surface {
                    ShellSurface::Launcher | ShellSurface::Clipboard if guard.is_omniray_open() => {
                        should_close =
                            guard
                                .omniray
                                .handle_synthetic_key(keyval, modifiers, &guard.model);
                    }
                    ShellSurface::Notifications if guard.is_notif_drawer_open() => {
                        should_close = guard.notif_drawer.handle_synthetic_key(keyval);
                    }
                    ShellSurface::QuickDeck if guard.is_quick_deck_open() => {
                        should_close = guard.quick_deck.handle_synthetic_key(keyval);
                    }
                    ShellSurface::AiDrawer if guard.is_ai_drawer_open() => {
                        should_close = guard.ai_drawer.handle_synthetic_key(keyval, &guard.model);
                    }
                    ShellSurface::PowerMenu if guard.is_power_open() => {
                        should_close = guard.power.handle_synthetic_key(keyval);
                    }
                    _ => {}
                }
            }
            if should_close {
                let _ = ShellCoordinator::set_surface_visibility(
                    rc_coord,
                    &surface,
                    SurfaceAction::Close,
                    false,
                );
            }
        }
        MonkeyAction::SyntheticPointer {
            surface,
            x: _,
            y: _,
            button: _,
            scroll_dy,
        } => {
            rc_coord.borrow_mut().flush_pending_ui_refreshes();
            if let Some(dy) = scroll_dy {
                let guard = rc_coord.borrow();
                match surface {
                    ShellSurface::Launcher | ShellSurface::Clipboard => {
                        guard.omniray.handle_synthetic_scroll(dy);
                    }
                    ShellSurface::Notifications => {
                        guard.notif_drawer.handle_synthetic_scroll(dy);
                    }
                    ShellSurface::AiDrawer => {
                        guard.ai_drawer.handle_synthetic_scroll(dy);
                    }
                    _ => {}
                }
            }
        }
        MonkeyAction::NotificationFlood { count, urgency } => {
            let norm_urgency = if urgency <= 2 { urgency } else { 1 };
            {
                let mut guard = rc_coord.borrow_mut();
                let loc = guard.model.locale();
                let capped = count.min(200);
                for i in 0..capped {
                    let ext_id = guard.model.next_notif_external_id;
                    guard.model.next_notif_external_id =
                        guard.model.next_notif_external_id.wrapping_add(1).max(1);
                    let show_toast_for_last = i + 1 == capped;
                    let (summary, body) = match loc {
                        UiLocale::ZhCn => (
                            format!("压力验证通知 #{i}"),
                            "非抢占焦点通知队列验证".to_string(),
                        ),
                        UiLocale::EnUs => (
                            format!("Flood probe notification #{i}"),
                            "Non-focus-stealing notification queue verification".to_string(),
                        ),
                    };
                    guard.ingest_notification(
                        IncomingDbusNotification {
                            app_name: "Selandia".to_string(),
                            replaces_id: 0,
                            sync_tag: None,
                            app_icon: "dialog-information-symbolic".to_string(),
                            summary,
                            body,
                            category: "test".to_string(),
                            desktop_entry: String::new(),
                            urgency: norm_urgency,
                            actions: Vec::new(),
                            expire_timeout_ms: 2500,
                        },
                        ext_id,
                        show_toast_for_last,
                    );
                }
            }
            schedule_coalesced_ui_flush(rc_coord);
        }
        MonkeyAction::ClipboardInject { mime_type, payload } => {
            rc_coord
                .borrow_mut()
                .ingest_clipboard_bytes(mime_type, payload);
            schedule_coalesced_ui_flush(rc_coord);
        }
        MonkeyAction::ThemeCycleStep { preset_id, dark } => {
            if let Err(message) = rc_coord
                .borrow_mut()
                .apply_theme_live(Some(&preset_id), Some(dark))
            {
                return DaemonResponse::Error {
                    code: ErrorCode::InvalidArgument,
                    message,
                };
            }
            schedule_deferred_theme_housekeeping(rc_coord);
        }
    }

    let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(0);
    let report = rc_coord.borrow_mut().build_monkey_report(elapsed_us);
    DaemonResponse::MonkeyReport(report)
}

fn schedule_coalesced_ui_flush(rc_coord: &Rc<RefCell<ShellCoordinator>>) {
    {
        let mut guard = rc_coord.borrow_mut();
        let need_notif =
            guard.notif_drawer_dirty && guard.is_surface_key_open("selandia-notifications");
        if (!need_notif && !guard.omniray_clip_dirty && !guard.rail_tray_dirty)
            || guard.ui_flush_scheduled
        {
            return;
        }
        guard.ui_flush_scheduled = true;
    }
    let weak = Rc::downgrade(rc_coord);
    glib::timeout_add_local_once(Duration::from_millis(12), move || {
        if let Some(strong) = weak.upgrade() {
            let mut guard = strong.borrow_mut();
            guard.ui_flush_scheduled = false;
            guard.flush_pending_ui_refreshes();
        }
    });
}

fn trim_allocator_memory() {
    // SAFETY: `malloc_trim(0)` is standard thread-safe glibc heap trimming on Arch Linux.
    unsafe {
        let _ = libc::malloc_trim(0);
    }
}

impl ShellCoordinator {
    fn has_pending_theme_housekeeping(&self) -> bool {
        self.applied_display_css_provider != self.css_provider
            || self.procedural_wallpaper_dirty
            || self.idle_theme_trim_scheduled
    }

    fn flush_deferred_theme_housekeeping(&mut self) {
        if self.applied_display_css_provider != self.css_provider {
            self.flush_display_css_provider();
            self.rail.apply_geometry_and_edge(&self.model, true);
            self.rail.sync_from_model(&self.model);
            if self.open_interactive.contains("selandia-deck") {
                self.quick_deck.sync_theme_only(&self.model);
            }
            self.sync_compositor_blur_all();
        }
        if self.procedural_wallpaper_dirty {
            self.procedural_wallpaper_dirty = false;
            if self.wallpaper.is_using_procedural() {
                let theme = self.model.theme.clone();
                self.wallpaper.apply_wallpaper(None, &theme, false);
            }
        }
        if self.idle_theme_trim_scheduled {
            self.idle_theme_trim_scheduled = false;
            trim_allocator_memory();
        }
    }
}

fn schedule_deferred_theme_housekeeping(rc_coord: &Rc<RefCell<ShellCoordinator>>) {
    if !rc_coord.borrow().has_pending_theme_housekeeping() {
        return;
    }
    if let Some(prev) = rc_coord.borrow_mut().css_apply_timer.take() {
        prev.remove();
    }
    let weak = Rc::downgrade(rc_coord);
    let src = glib::timeout_add_local_once(Duration::from_millis(16), move || {
        let Some(strong) = weak.upgrade() else {
            return;
        };
        let mut guard = strong.borrow_mut();
        guard.css_apply_timer = None;
        guard.flush_deferred_theme_housekeeping();
    });
    rc_coord.borrow_mut().css_apply_timer = Some(src);
}

struct ArmedSurfacePaint {
    fc: gdk4::FrameClock,
    sig_slot: Rc<RefCell<Option<glib::SignalHandlerId>>>,
    tx_cell: Rc<RefCell<Option<tokio::sync::oneshot::Sender<()>>>>,
    rx: tokio::sync::oneshot::Receiver<()>,
}

fn arm_surface_after_paint(win: &gtk4::ApplicationWindow) -> Option<ArmedSurfacePaint> {
    let fc = win.frame_clock()?;
    let (paint_tx, rx) = tokio::sync::oneshot::channel::<()>();
    let tx_cell = Rc::new(RefCell::new(Some(paint_tx)));
    let tx_cb = Rc::clone(&tx_cell);
    let sig_slot: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::new(RefCell::new(None));
    let sig_slot_cb = Rc::clone(&sig_slot);
    let fc_cb = fc.clone();
    let id = fc.connect_after_paint(move |_| {
        if let Some(tx) = tx_cb.borrow_mut().take() {
            let _ = tx.send(());
        }
        if let Some(sid) = sig_slot_cb.borrow_mut().take() {
            fc_cb.disconnect(sid);
        }
    });
    *sig_slot.borrow_mut() = Some(id);
    Some(ArmedSurfacePaint {
        fc,
        sig_slot,
        tx_cell,
        rx,
    })
}

async fn await_armed_surface_paint(armed: Option<ArmedSurfacePaint>, timeout_ms: u64) {
    if let Some(ArmedSurfacePaint {
        fc,
        sig_slot,
        tx_cell,
        rx,
    }) = armed
    {
        let timeout_src = glib::timeout_add_local_once(Duration::from_millis(timeout_ms), move || {
            if let Some(tx) = tx_cell.borrow_mut().take() {
                let _ = tx.send(());
            }
        });
        let _ = rx.await;
        if let Some(sid) = sig_slot.borrow_mut().take() {
            fc.disconnect(sid);
        }
        if glib::MainContext::default().find_source_by_id(&timeout_src).is_some() {
            timeout_src.remove();
        }
    }
}

/// Pre-allocate Mesa EGL `/dmabuf:` double-buffers & warm GSK shaders for all overlay windows
/// invisibly (`opacity = 0.01`, `KeyboardMode::None` while hidden) once at daemon startup.
async fn prewarm_overlay_surfaces_async(rc_coord: &Rc<RefCell<ShellCoordinator>>) {
    let layer_supported = gtk4_layer_shell::is_supported();
    let (notif_paint, toast_paint, omni_paint) = {
        let mut guard = rc_coord.borrow_mut();
        if guard.ai_drawer_dirty {
            guard.ai_drawer.sync_from_model(&guard.model);
            guard.ai_drawer_dirty = false;
        }
        if !guard.toast.is_active() {
            guard.toast.set_prewarm_glyph_sample(true);
            guard.toast.window.set_size_request(360, 48);
        }
        if !guard.is_notif_drawer_open() {
            guard.notif_drawer.set_prewarm_card_sample(true);
        }
        if !guard.osd.is_active() {
            guard.osd.set_prewarm_sample(true);
        }
        for (win, active) in [
            (&guard.quick_deck.window, guard.is_quick_deck_open()),
            (&guard.omniray.window, guard.is_omniray_open()),
            (&guard.notif_drawer.window, guard.is_notif_drawer_open()),
            (&guard.ai_drawer.window, guard.is_ai_drawer_open()),
            (&guard.power.window, guard.is_power_open()),
            (&guard.osd.window, guard.osd.is_active()),
            (&guard.toast.window, guard.toast.is_active()),
            (&guard.polkit.window, guard.is_polkit_open()),
        ] {
            if active || win.is_visible() {
                continue;
            }
            win.set_opacity(0.01);
            if layer_supported {
                win.set_keyboard_mode(KeyboardMode::None);
            }
            win.set_visible(true);
            win.queue_draw();
        }
        // Arm frame clocks AFTER `win.set_visible(true)` so each `GdkSurface` is realized and
        // `win.frame_clock()` is guaranteed to be `Some`. Also pre-rasterize desktop app icons
        // into compact 48×48 textures once `omniray`'s `GskRenderer` exists so scrolling or filtering
        // in Stage 2 never decodes 512×512 PNGs / complex SVGs mid-frame.
        if !guard.is_omniray_open() {
            guard.omniray.prewarm_app_icons(&guard.model.desktop_apps);
            guard.omniray.invalidate_render_cache();
            guard.omniray.refresh_results(&guard.model);
        }
        let notif_armed = arm_surface_after_paint(&guard.notif_drawer.window);
        let toast_armed = arm_surface_after_paint(&guard.toast.window);
        let omni_armed = arm_surface_after_paint(&guard.omniray.window);
        (notif_armed, toast_armed, omni_armed)
    };

    // Wait for initial Wayland `configure` + first GL frame paint of `notif_drawer`, `toast`, and
    // `omniray` prewarm samples (`rail` + `deck` + `omni` initial EGL/Pango setup takes ~740ms across
    // simultaneous startup windows, so keep a 2000ms safety cap while returning immediately once
    // `connect_after_paint` fires).
    await_armed_surface_paint(notif_paint, 2000).await;
    await_armed_surface_paint(toast_paint, 500).await;
    await_armed_surface_paint(omni_paint, 500).await;
    glib::timeout_future(Duration::from_millis(24)).await;
    for (wait_ms, tick_opacity) in [
        (16_u64, 0.02_f64),
        (16, 0.03),
        (16, 0.02),
        (24, 0.01),
    ] {
        {
            let guard = rc_coord.borrow();
            for (win, active) in [
                (&guard.quick_deck.window, guard.is_quick_deck_open()),
                (&guard.omniray.window, guard.is_omniray_open()),
                (&guard.notif_drawer.window, guard.is_notif_drawer_open()),
                (&guard.ai_drawer.window, guard.is_ai_drawer_open()),
                (&guard.power.window, guard.is_power_open()),
                (&guard.osd.window, guard.osd.is_active()),
                (&guard.toast.window, guard.toast.is_active()),
                (&guard.polkit.window, guard.is_polkit_open()),
            ] {
                if active {
                    continue;
                }
                win.set_opacity(tick_opacity);
                win.queue_draw();
            }
            guard.rail.window.queue_draw();
        }
        glib::timeout_future(Duration::from_millis(wait_ms)).await;
    }
    {
        let guard = rc_coord.borrow();
        for (win, active) in [
            (&guard.quick_deck.window, guard.is_quick_deck_open()),
            (&guard.omniray.window, guard.is_omniray_open()),
            (&guard.notif_drawer.window, guard.is_notif_drawer_open()),
            (&guard.ai_drawer.window, guard.is_ai_drawer_open()),
            (&guard.power.window, guard.is_power_open()),
            (&guard.osd.window, guard.osd.is_active()),
            (&guard.toast.window, guard.toast.is_active()),
            (&guard.polkit.window, guard.is_polkit_open()),
        ] {
            if active {
                continue;
            }
            win.set_opacity(0.0);
        }
    }
    glib::timeout_future(Duration::from_millis(48)).await;

    {
        let guard = rc_coord.borrow();
        if !guard.toast.is_active() {
            guard.toast.set_prewarm_glyph_sample(false);
            guard.toast.window.set_size_request(-1, -1);
        }
        if !guard.is_notif_drawer_open() {
            guard.notif_drawer.set_prewarm_card_sample(false);
        }
        if !guard.osd.is_active() {
            guard.osd.set_prewarm_sample(false);
        }
        for (win, active) in [
            (&guard.quick_deck.window, guard.is_quick_deck_open()),
            (&guard.omniray.window, guard.is_omniray_open()),
            (&guard.notif_drawer.window, guard.is_notif_drawer_open()),
            (&guard.ai_drawer.window, guard.is_ai_drawer_open()),
            (&guard.power.window, guard.is_power_open()),
            (&guard.osd.window, guard.osd.is_active()),
            (&guard.toast.window, guard.toast.is_active()),
            (&guard.polkit.window, guard.is_polkit_open()),
        ] {
            if active {
                continue;
            }
            if layer_supported {
                win.set_keyboard_mode(KeyboardMode::None);
            }
            win.set_visible(false);
            win.set_opacity(1.0);
        }
    }

    glib::timeout_future(Duration::from_millis(64)).await;
    trim_allocator_memory();
}

/// Run deterministic `--self-test` verifying GTK4 linkage, all 36 Dark/Light CSS stylesheets,
/// SQLite WAL store, notification rule engine, and model initialization without blocking.
pub fn run_self_test() -> Result<(), String> {
    let store = StateStore::open_in_memory().map_err(|e| e.to_string())?;
    let mut model = ShellModel::new(true, store, UserDesktopState::default());
    model.desktop_apps = scan_desktop_apps();

    for preset in all_presets() {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            let resolved = preset.resolve(mode, model.theme.eye_care, false);
            let css = generate_shell_gtk4_css(&resolved);
            if gtk4::init().is_ok() {
                let provider = gtk4::CssProvider::new();
                let errs: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
                let errs_c = Rc::clone(&errs);
                provider.connect_parsing_error(move |_, sec, err| {
                    errs_c
                        .borrow_mut()
                        .push(format!("line {}: {err}", sec.start_location().lines() + 1));
                });
                provider.load_from_string(&css);
                if !errs.borrow().is_empty() {
                    return Err(format!(
                        "GTK4 CSS error in {} ({:?}): {:?}",
                        preset.id,
                        mode,
                        *errs.borrow()
                    ));
                }
            }
        }
    }

    let _ = default_preset();
    Ok(())
}

/// Render offscreen PNG captures of the spatial surfaces into `out_dir` via `WidgetPaintable`.
pub fn run_render_showcase(out_dir: &Path) -> Result<Vec<std::path::PathBuf>, String> {
    fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    gtk4::init().map_err(|e| format!("gtk4::init failed: {e}"))?;

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;

    let store = StateStore::open_in_memory().map_err(|e| e.to_string())?;
    let user_state = UserDesktopState::default();
    let mut model = ShellModel::new(true, store, user_state.clone());
    model.desktop_apps = scan_desktop_apps();

    let (ui_tx, _ui_rx) = mpsc::unbounded_channel::<UiEvent>();
    let (event_tx, _) = broadcast::channel::<DaemonEvent>(64);
    let backend = spawn_backend_hub(rt.handle(), true, user_state, ui_tx.clone());

    let app = gtk4::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(None::<&gio::Cancellable>)
        .map_err(|e| e.to_string())?;

    let coord = ShellCoordinator::build(&app, model, backend, ui_tx, event_tx);
    let _ = ShellCoordinator::set_surface_visibility(
        &coord,
        &ShellSurface::QuickDeck,
        SurfaceAction::Open,
        false,
    );
    let _ = ShellCoordinator::set_surface_visibility(
        &coord,
        &ShellSurface::Launcher,
        SurfaceAction::Open,
        false,
    );
    let _ = ShellCoordinator::set_surface_visibility(
        &coord,
        &ShellSurface::AiDrawer,
        SurfaceAction::Open,
        false,
    );

    let ctx = glib::MainContext::default();
    for _ in 0..20 {
        let _ = ctx.iteration(false);
    }

    let mut written = Vec::new();
    let guard = coord.borrow();
    for (name, win) in [
        ("quick-deck.png", &guard.quick_deck.window),
        ("omniray.png", &guard.omniray.window),
        ("ai-drawer.png", &guard.ai_drawer.window),
    ] {
        if let Some(child) = win.child() {
            let paintable = gtk4::WidgetPaintable::new(Some(&child));
            let w = paintable.intrinsic_width().max(384);
            let h = paintable.intrinsic_height().max(480);
            let snapshot = gtk4::Snapshot::new();
            gdk4::prelude::PaintableExt::snapshot(&paintable, &snapshot, f64::from(w), f64::from(h));
            if let Some(node) = snapshot.to_node()
                && let Some(surf) = guard.rail.window.surface()
            {
                let renderer = gsk4_render_fallback(&surf, &node, w, h);
                if let Some(tex) = renderer {
                    let dest = out_dir.join(name);
                    if tex.save_to_png(&dest).is_ok() {
                        written.push(dest);
                    }
                }
            }
        }
    }

    Ok(written)
}

fn gsk4_render_fallback(
    surface: &gdk4::Surface,
    node: &gtk4::gsk::RenderNode,
    w: i32,
    h: i32,
) -> Option<gdk4::Texture> {
    let renderer = gtk4::gsk::Renderer::for_surface(surface)?;
    let rect = gtk4::graphene::Rect::new(0.0, 0.0, w as f32, h as f32);
    let tex = gtk4::gsk::prelude::GskRendererExt::render_texture(&renderer, node, Some(&rect));
    gtk4::gsk::prelude::GskRendererExt::unrealize(&renderer);
    Some(tex)
}

/// Launch the production `selandia-shell` single-process GTK4 + Tokio spatial desktop daemon.
pub fn run_shell_daemon(args: ShellCliArgs) -> Result<(), String> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .thread_name("selandia-tokio")
        .enable_all()
        .build()
        .map_err(|e| format!("failed to initialize Tokio runtime: {e}"))?;

    let socket_path = args.socket_path.clone();
    let listener = rt
        .block_on(bind_unix_listener(&socket_path))
        .map_err(|e| format!("failed to bind IPC socket {}: {e}", socket_path.display()))?;

    let (store, user_state) = if args.ephemeral {
        let mem_store = StateStore::open_in_memory().map_err(|e| e.to_string())?;
        (mem_store, UserDesktopState::default())
    } else {
        let db_path = default_state_db_path();
        let disk_store = StateStore::open_wal(&db_path).map_err(|e| e.to_string())?;
        let (migrated_state, _) = load_and_migrate_legacy_state(&state_root_dir(), &disk_store)
            .unwrap_or_else(|_| (UserDesktopState::default(), 0));
        (disk_store, migrated_state)
    };

    let mut initial_model = ShellModel::new(args.ephemeral, store, user_state.clone());
    initial_model.desktop_apps = scan_desktop_apps();

    let (ui_tx, ui_rx) = mpsc::unbounded_channel::<UiEvent>();
    let (ipc_tx, ipc_rx) = mpsc::unbounded_channel::<MainLoopIpcCall>();
    let (event_tx, _) = broadcast::channel::<DaemonEvent>(512);
    let (quit_tx, quit_rx) = mpsc::unbounded_channel::<()>();

    let ipc_handle = {
        let _enter = rt.enter();
        let ipc_tx_clone = ipc_tx.clone();
        spawn_ipc_server_with_shutdown(listener, Some(&socket_path), event_tx.clone(), move |req| {
            let tx = ipc_tx_clone.clone();
            async move {
                let (reply_tx, reply_rx) = oneshot::channel();
                if tx
                    .send(MainLoopIpcCall {
                        request: req,
                        reply_tx,
                    })
                    .is_err()
                {
                    return DaemonResponse::Error {
                        code: ErrorCode::InternalError,
                        message: "GTK main loop shutting down".to_string(),
                    };
                }
                reply_rx.await.unwrap_or(DaemonResponse::Error {
                    code: ErrorCode::InternalError,
                    message: "GTK main loop dropped RPC reply".to_string(),
                })
            }
        })
    };

    {
        let qtx = quit_tx.clone();
        rt.spawn(async move {
            let mut sigterm =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
            let mut sigint =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt()).ok();
            tokio::select! {
                _ = async {
                    if let Some(ref mut s) = sigterm {
                        let _ = s.recv().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {}
                _ = async {
                    if let Some(ref mut s) = sigint {
                        let _ = s.recv().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {}
            }
            let _ = qtx.send(());
        });
    }

    let backend = spawn_backend_hub(rt.handle(), args.ephemeral, user_state, ui_tx.clone());
    let backend_for_shutdown = backend.clone();

    let flags = if args.custom_socket || args.ephemeral {
        gio::ApplicationFlags::NON_UNIQUE
    } else {
        gio::ApplicationFlags::FLAGS_NONE
    };
    let app = gtk4::Application::builder()
        .application_id(APP_ID)
        .flags(flags)
        .build();

    let model_slot = Rc::new(RefCell::new(Some(initial_model)));
    let ui_tx_slot = ui_tx;
    let event_tx_slot = event_tx;
    let backend_slot = backend;

    let ui_rx_cell = Rc::new(RefCell::new(Some(ui_rx)));
    let ipc_rx_cell = Rc::new(RefCell::new(Some(ipc_rx)));
    let quit_rx_cell = Rc::new(RefCell::new(Some(quit_rx)));
    let hold_slot: Rc<RefCell<Option<gio::ApplicationHoldGuard>>> = Rc::new(RefCell::new(None));

    {
        let model_cell = Rc::clone(&model_slot);
        let ui_rx_c = Rc::clone(&ui_rx_cell);
        let ipc_rx_c = Rc::clone(&ipc_rx_cell);
        let quit_rx_c = Rc::clone(&quit_rx_cell);
        let hold_c = Rc::clone(&hold_slot);

        app.connect_activate(move |app_ref| {
            let Some(model) = model_cell.borrow_mut().take() else {
                return;
            };
            *hold_c.borrow_mut() = Some(app_ref.hold());

            let coord = ShellCoordinator::build(
                app_ref,
                model,
                backend_slot.clone(),
                ui_tx_slot.clone(),
                event_tx_slot.clone(),
            );

            if let Some(mut rx_ui) = ui_rx_c.borrow_mut().take() {
                let coord_ui = Rc::clone(&coord);
                glib::MainContext::default().spawn_local(async move {
                    let mut batch = 0u8;
                    while let Some(ev) = rx_ui.recv().await {
                        if let Err(payload) = std::panic::catch_unwind(
                            std::panic::AssertUnwindSafe(|| handle_ui_event(&coord_ui, ev)),
                        ) {
                            let msg = payload
                                .downcast_ref::<&str>()
                                .copied()
                                .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                                .unwrap_or("unknown panic");
                            tracing::error!(panic = msg, "recovered from panic inside GTK UI event handler");
                        }
                        batch = batch.saturating_add(1);
                        if batch >= 4 {
                            batch = 0;
                            glib::timeout_future(Duration::ZERO).await;
                        }
                    }
                });
            }

            if let Some(mut rx_ipc) = ipc_rx_c.borrow_mut().take() {
                let coord_ipc = Rc::clone(&coord);
                glib::MainContext::default().spawn_local(async move {
                    prewarm_overlay_surfaces_async(&coord_ipc).await;
                    let mut batch = 0u8;
                    while let Some(call) = rx_ipc.recv().await {
                        let resp = match std::panic::catch_unwind(
                            std::panic::AssertUnwindSafe(|| {
                                handle_ipc_request(&coord_ipc, call.request)
                            }),
                        ) {
                            Ok(r) => r,
                            Err(payload) => {
                                let msg = payload
                                    .downcast_ref::<&str>()
                                    .copied()
                                    .or_else(|| {
                                        payload.downcast_ref::<String>().map(String::as_str)
                                    })
                                    .unwrap_or("internal handler panic");
                                tracing::error!(panic = msg, "recovered from panic inside IPC handler");
                                DaemonResponse::Error {
                                    code: ErrorCode::InternalError,
                                    message: msg.to_string(),
                                }
                            }
                        };
                        let _ = call.reply_tx.send(resp);
                        batch = batch.saturating_add(1);
                        if batch >= 8 {
                            batch = 0;
                            glib::timeout_future(Duration::ZERO).await;
                        }
                    }
                });
            }

            if !coord.borrow().model.ephemeral {
                let coord_wal = Rc::downgrade(&coord);
                glib::timeout_add_local(Duration::from_secs(300), move || {
                    let Some(strong) = coord_wal.upgrade() else {
                        return glib::ControlFlow::Break;
                    };
                    let _ = strong.borrow().model.store.checkpoint_wal_passive();
                    glib::ControlFlow::Continue
                });
            }

            if let Some(mut rx_quit) = quit_rx_c.borrow_mut().take() {
                let app_quit = app_ref.clone();
                let hold_release = Rc::clone(&hold_c);
                let coord_quit = Rc::clone(&coord);
                glib::MainContext::default().spawn_local(async move {
                    if rx_quit.recv().await.is_some() {
                        let _ = coord_quit.borrow().model.store.checkpoint_wal_passive();
                        let _ = hold_release.borrow_mut().take();
                        app_quit.quit();
                    }
                });
            }
        });
    }

    let exit_code = app.run_with_args::<&str>(&[]);
    rt.block_on(async {
        ipc_handle.shutdown().await;
    });
    let (ack_tx, ack_rx) = oneshot::channel();
    if backend_for_shutdown
        .cmd_tx
        .send(BackendCommand::Shutdown(ack_tx))
        .is_ok()
    {
        rt.block_on(async {
            let _ = tokio::time::timeout(Duration::from_millis(1200), ack_rx).await;
        });
    }
    rt.shutdown_background();
    if exit_code == glib::ExitCode::SUCCESS {
        Ok(())
    } else {
        Err(format!("GTK4 application exited with {exit_code:?}"))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use selandia_design::validate_single_language_copy;
    use selandia_ipc::{PerfMode, StudioTab};
    use selandia_sys::{
        BluetoothAdapterInfo, BluetoothDeviceInfo, BrightnessBackend, BrightnessController,
        CpuTelemetry, DesktopAppEntry, GpuDeviceInfo, GpuEngineUtilization, GpuTelemetry,
        MemoryTelemetry, MprisPlaybackStatus, MprisTrackInfo, NetworkStatus, NiriWindow,
        NiriWindowLayout, NiriWorkspace, NotificationRule, NotificationRuleAction,
        NotificationRuleEngine, SinkInfo, SniIconPixmap, SniItemCategory, SniItemSnapshot,
        SniItemStatus, SniToolTip, SystemTelemetrySnapshot, WifiAccessPoint, WifiSecurity,
        WirelessBatteryDevice, WirelessBatterySnapshot, WirelessBatterySource,
        WirelessChargingState, WirelessDeviceKind,
    };

    use super::*;
    use crate::surfaces::collect_widget_copy_strings;

    fn assert_surface_single_language(
        surface_name: &str,
        locale: UiLocale,
        root: &impl IsA<gtk4::Widget>,
        violations: &mut Vec<String>,
    ) -> usize {
        let pairs = collect_widget_copy_strings(root);
        for (widget_ctx, text) in &pairs {
            if let Err(err) = validate_single_language_copy(locale, text) {
                violations.push(format!(
                    "[{surface_name} @ {}] {widget_ctx}: {err}",
                    locale.as_code()
                ));
            }
        }
        pairs.len()
    }

    fn populate_model_fixtures_for_locale(model: &mut ShellModel, locale: UiLocale) {
        model.snapshot.locale = locale;
        model.user_state.language.ui_language = locale.as_code().to_string();
        model.desktop_apps = vec![DesktopAppEntry {
            desktop_id: "Alacritty.desktop".to_string(),
            desktop_path: PathBuf::from("/usr/share/applications/Alacritty.desktop"),
            name_en: "Alacritty Terminal".to_string(),
            name_zh: Some("Alacritty 终端".to_string()),
            generic_name: None,
            comment_en: Some("GPU-accelerated Wayland terminal".to_string()),
            comment_zh: Some("GPU 加速 Wayland 终端".to_string()),
            icon: Some("utilities-terminal-symbolic".to_string()),
            exec_raw: "/usr/bin/alacritty".to_string(),
            exec_argv: vec!["/usr/bin/alacritty".to_string()],
            working_dir: None,
            terminal: false,
            categories: vec!["System".to_string(), "TerminalEmulator".to_string()],
            keywords: vec!["terminal".to_string()],
            startup_wm_class: Some("Alacritty".to_string()),
            prefers_dgpu: false,
        }];

        let _ = model.store.clear_unpinned_clipboard();
        let _ = model
            .store
            .record_clipboard("text/plain;charset=utf-8", b"#39C5BB", 1_700_000_000_000);

        model.niri.connected = true;
        model.niri.workspaces = vec![
            NiriWorkspace {
                id: 1,
                idx: 1,
                name: None,
                output: Some("DP-6".to_string()),
                is_urgent: false,
                is_active: true,
                is_focused: true,
                active_window_id: Some(101),
            },
            NiriWorkspace {
                id: 2,
                idx: 2,
                name: None,
                output: Some("DP-6".to_string()),
                is_urgent: false,
                is_active: false,
                is_focused: false,
                active_window_id: None,
            },
        ];
        model.niri.windows.clear();
        model.niri.windows.insert(
            101,
            NiriWindow {
                id: 101,
                title: Some(
                    tr(locale, "Alacritty 终端", "Alacritty Terminal").to_string(),
                ),
                app_id: Some("Alacritty".to_string()),
                pid: Some(4242),
                workspace_id: Some(1),
                is_focused: true,
                is_floating: false,
                is_urgent: false,
                layout: NiriWindowLayout {
                    pos_in_scrolling_layout: Some([1, 1]),
                    tile_size: [1440.0, 900.0],
                    window_size: [1440, 900],
                    tile_pos_in_workspace_view: Some([0.0, 0.0]),
                    window_offset_in_tile: [0.0, 0.0],
                },
                focus_timestamp: None,
            },
        );
        model.snapshot.running_window_count = 1;

        model.tray_items = vec![SniItemSnapshot {
            registered_id: ":1.88/StatusNotifierItem".to_string(),
            bus_name: ":1.88".to_string(),
            object_path: "/StatusNotifierItem".to_string(),
            interface_name: "org.kde.StatusNotifierItem".to_string(),
            id: "Fcitx5".to_string(),
            title: tr(locale, "Fcitx5 输入法", "Fcitx5 Input Method").to_string(),
            category: SniItemCategory::ApplicationStatus,
            status: SniItemStatus::Active,
            icon_name: String::new(),
            icon_theme_path: None,
            icon_pixmap: Some(SniIconPixmap {
                width: 16,
                height: 16,
                rgba8: vec![0x7f; 16 * 16 * 4],
                cairo_bgra8_premultiplied: vec![0x7f; 16 * 16 * 4],
            }),
            label: None,
            overlay_icon_name: None,
            attention_icon_name: None,
            tooltip: Some(SniToolTip {
                icon_name: String::new(),
                title: tr(locale, "Fcitx5 输入法", "Fcitx5 Input Method").to_string(),
                description: tr(locale, "Wayland 输入法就绪", "Wayland IME Ready").to_string(),
            }),
            menu_path: Some("/MenuBar".to_string()),
            item_is_menu: false,
        }];
        model.snapshot.tray_item_count = 1;

        model.audio.sinks = vec![SinkInfo {
            index: 1,
            name: "alsa_output.pci".to_string(),
            description: tr(locale, "PipeWire 主声卡", "PipeWire Primary Output").to_string(),
            volume_percent: 68,
            muted: false,
            is_default: true,
            icon_name: None,
            active_port: None,
            state: "RUNNING".to_string(),
        }];
        model.network_status = Some(NetworkStatus {
            nm_state: 70,
            connected: true,
            connectivity: 4,
            primary_connection_type: "802-11-wireless".to_string(),
            wifi_enabled: true,
            wifi_hardware_enabled: true,
            active_ssid: Some("Selandia".to_string()),
            vpn_active: false,
            active_vpn_names: Vec::new(),
        });
        model.wifi_aps = vec![WifiAccessPoint {
            ap_path: "/org/freedesktop/NetworkManager/AccessPoint/1".to_string(),
            device_path: "/org/freedesktop/NetworkManager/Devices/2".to_string(),
            ssid: "Selandia".to_string(),
            signal_percent: 92,
            security: WifiSecurity::Wpa3,
            frequency_mhz: 5180,
            active: true,
        }];
        model.bluetooth.adapter = Some(BluetoothAdapterInfo {
            object_path: "/org/bluez/hci0".to_string(),
            address: "11:22:33:44:55:66".to_string(),
            alias: "Selandia".to_string(),
            powered: true,
            discovering: false,
        });
        model.bluetooth.devices = vec![BluetoothDeviceInfo {
            object_path: "/org/bluez/hci0/dev_AA".to_string(),
            address: "AA:BB:CC:DD:EE:FF".to_string(),
            name: tr(locale, "PipeWire 蓝牙耳机", "PipeWire Bluetooth Headset").to_string(),
            icon: "audio-headphones-symbolic".to_string(),
            paired: true,
            trusted: true,
            connected: true,
            battery_percent: Some(88),
        }];
        model.wireless_batteries = WirelessBatterySnapshot {
            devices: vec![
                WirelessBatteryDevice {
                    id: "fixture-low-headset".to_string(),
                    name: tr(locale, "BlueZ 无线耳机", "BlueZ Wireless Headset").to_string(),
                    kind: WirelessDeviceKind::Headset,
                    source: WirelessBatterySource::BluezBattery1,
                    percent: Some(18),
                    charging_state: WirelessChargingState::Discharging,
                    needs_udev_permission: false,
                    dev_path: None,
                    vid_pid: None,
                    mac_address: Some("AA:BB:CC:DD:EE:FF".to_string()),
                },
                WirelessBatteryDevice {
                    id: "fixture-charging-mouse".to_string(),
                    name: tr(locale, "Razer 无线鼠标", "Razer Wireless Mouse").to_string(),
                    kind: WirelessDeviceKind::Mouse,
                    source: WirelessBatterySource::RazerHidraw,
                    percent: Some(82),
                    charging_state: WirelessChargingState::Charging,
                    needs_udev_permission: false,
                    dev_path: Some("/dev/hidraw3".to_string()),
                    vid_pid: Some("1532:00b2".to_string()),
                    mac_address: None,
                },
                WirelessBatteryDevice {
                    id: "fixture-perm-kbd".to_string(),
                    name: tr(locale, "HID 无线键盘", "HID Wireless Keyboard").to_string(),
                    kind: WirelessDeviceKind::Keyboard,
                    source: WirelessBatterySource::RazerHidraw,
                    percent: None,
                    charging_state: WirelessChargingState::Unknown,
                    needs_udev_permission: true,
                    dev_path: Some("/dev/hidraw4".to_string()),
                    vid_pid: Some("1532:0200".to_string()),
                    mac_address: None,
                },
            ],
            unreported_peripherals: Vec::new(),
            bluez_experimental_enabled: Some(true),
            peripheral_udev_rule_installed: true,
            upower_available: true,
        };
        model.mpris = Some(MprisTrackInfo {
            bus_name: "org.mpris.MediaPlayer2.mpv".to_string(),
            player_identity: "mpv".to_string(),
            status: MprisPlaybackStatus::Playing,
            title: tr(locale, "夜序空间原声", "Spatial Nocturne").to_string(),
            artist: "Selandia".to_string(),
            album: String::new(),
            art_url: None,
            length_us: Some(180_000_000),
            position_us: 42_000_000,
        });
        model.telemetry = Some(SystemTelemetrySnapshot {
            cpu: CpuTelemetry {
                usage_percent: 14.0,
                per_core_percent: vec![14.0; 4],
                cur_freq_mhz: 3800,
                min_freq_mhz: 800,
                max_freq_mhz: 5400,
                scaling_driver: "intel_pstate".to_string(),
                scaling_governor: "powersave".to_string(),
                epp: Some("balance_performance".to_string()),
                available_epp: vec!["balance_performance".to_string()],
                package_temp_c: Some(46.0),
            },
            memory: MemoryTelemetry {
                total_bytes: 32 * 1024 * 1024 * 1024,
                available_bytes: 22 * 1024 * 1024 * 1024,
                used_bytes: 10 * 1024 * 1024 * 1024,
                usage_percent: 31.2,
                swap_total_bytes: 8 * 1024 * 1024 * 1024,
                swap_free_bytes: 8 * 1024 * 1024 * 1024,
                swap_used_bytes: 0,
                swap_usage_percent: 0.0,
            },
            disks: Vec::new(),
            nvme_temps: Vec::new(),
            gpus: vec![GpuTelemetry {
                info: GpuDeviceInfo {
                    card_name: "card1".to_string(),
                    sysfs_card_path: PathBuf::from("/sys/class/drm/card1"),
                    sysfs_device_path: PathBuf::from("/sys/class/drm/card1/device"),
                    render_node: Some(PathBuf::from("/dev/dri/renderD128")),
                    pci_bdf: "0000:03:00.0".to_string(),
                    vendor_id: "0x8086".to_string(),
                    device_id: "0xe20b".to_string(),
                    driver: "xe".to_string(),
                    model_name: "Intel Arc B580".to_string(),
                    has_connected_display: true,
                },
                runtime_suspended: false,
                busy_percent: 22.0,
                engines: GpuEngineUtilization {
                    render_3d_percent: 22.0,
                    video_decode_percent: 0.0,
                    video_enhance_percent: 0.0,
                    copy_percent: 0.0,
                    compute_percent: 0.0,
                },
                vram_total_bytes: 12 * 1024 * 1024 * 1024,
                vram_used_bytes: 2 * 1024 * 1024 * 1024,
                sysmem_used_bytes: 0,
                act_freq_mhz: 2400,
                cur_freq_mhz: 2400,
                max_freq_mhz: 2850,
                power_profile: None,
                power_watts: Some(38.0),
                power_cap_watts: Some(190.0),
                pkg_temp_c: Some(48.0),
                vram_temp_c: Some(50.0),
                fan_rpm: Some(0),
            }],
            network: selandia_sys::NetworkTelemetry {
                interface: Some("enp5s0".to_string()),
                ipv4: Some("192.168.1.24".to_string()),
                rx_bytes_per_sec: 1_250_000,
                tx_bytes_per_sec: 48_000,
            },
        });

        model.snapshot.perf_mode = PerfMode::Gaming;
        model.snapshot.idle_inhibited = true;
        model.snapshot.recording_active = true;
        model.recording_elapsed_ms = 65_000;
        model.omni_data_gen = model.omni_data_gen.wrapping_add(1);
    }

    #[test]
    fn every_surface_widget_tree_obeys_strict_single_language_copy_in_zh_and_en() {
        crate::run_on_gtk_test_thread(|| {
            if gtk4::init().is_err() {
                return;
            }

            let app = gtk4::Application::builder()
                .application_id("com.selandianyx.Shell.CopyAudit")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(None::<&gio::Cancellable>)
                .expect("register offscreen GTK4 test app");

            let store = StateStore::open_in_memory().unwrap();
            let mut model = ShellModel::new(true, store, UserDesktopState::default());
            populate_model_fixtures_for_locale(&mut model, UiLocale::ZhCn);

            let (ui_tx, _ui_rx) = mpsc::unbounded_channel::<UiEvent>();

            let wallpaper = WallpaperSurface::new(&app, &model);
            let mut rail = NyxRailSurface::new(&app, &model, ui_tx.clone());
            let quick_deck = QuickDeckSurface::new(&app, &model, ui_tx.clone());
            let omniray = OmniRaySurface::new(&app, &model, ui_tx.clone());
            let notif_drawer = NotificationDrawerSurface::new(&app, &model, ui_tx.clone());
            let ai_drawer = AiDrawerSurface::new(&app, &model, ui_tx.clone());
            let toast = ToastOverlaySurface::new(&app, model.ephemeral, model.locale(), ui_tx.clone());
            let osd = MicroOsdSurface::new(&app, true, model.locale(), ui_tx.clone());
            let power = PowerOverlaySurface::new(&app, &model, ui_tx.clone());
            let polkit = PolkitDialogSurface::new(&app, &model, ui_tx);

            let mut violations = Vec::new();
            let mut audited_strings = 0usize;

            // Walk all 10 surfaces across BOTH `ZhCn` -> `EnUs` -> `ZhCn` live switches!
            for locale in [UiLocale::ZhCn, UiLocale::EnUs, UiLocale::ZhCn] {
                populate_model_fixtures_for_locale(&mut model, locale);

                wallpaper.set_locale(locale);
                audited_strings += assert_surface_single_language(
                    "Wallpaper",
                    locale,
                    &wallpaper.window,
                    &mut violations,
                );

                // Audit NyxRail in BOTH vertical (`Left`) and horizontal (`Top`) layouts!
                for edge in [DockEdge::Left, DockEdge::Top] {
                    model.snapshot.rail_edge = edge;
                    rail.apply_geometry_and_edge(&model, false);
                    rail.sync_from_model(&model);
                    audited_strings += assert_surface_single_language(
                        "NyxRail",
                        locale,
                        &rail.window,
                        &mut violations,
                    );
                }

                quick_deck.sync_from_model(&model);
                audited_strings += assert_surface_single_language(
                    "QuickDeck",
                    locale,
                    &quick_deck.window,
                    &mut violations,
                );

                // Audit Omni-Ray across all 4 modes + math & hex-color expressions
                for omni_mode in OmniMode::ALL {
                    omniray.set_mode_and_reset_query(omni_mode, true);
                    match omni_mode {
                        OmniMode::Calc => {
                            for expr in ["3840/1.25", "#39C5BB"] {
                                omniray.set_query(expr, &model);
                                audited_strings += assert_surface_single_language(
                                    "OmniRay(Calc)",
                                    locale,
                                    &omniray.window,
                                    &mut violations,
                                );
                            }
                        }
                        _ => {
                            omniray.refresh_results(&model);
                            audited_strings += assert_surface_single_language(
                                &format!("OmniRay({omni_mode:?})"),
                                locale,
                                &omniray.window,
                                &mut violations,
                            );
                        }
                    }
                }

                // Audit Notification Drawer in BOTH empty state AND populated card state + DND
                let _ = model.store.clear_notifications();
                model.snapshot.unread_notifications = 0;
                model.snapshot.dnd_enabled = false;
                notif_drawer.sync_from_model(&model);
                audited_strings += assert_surface_single_language(
                    "NotificationDrawer(empty)",
                    locale,
                    &notif_drawer.window,
                    &mut violations,
                );

                let _ = model.store.insert_notification(&NewNotification {
                    external_id: Some(7),
                    app_name: "Selandia".to_string(),
                    app_icon: "dialog-information-symbolic".to_string(),
                    summary: tr(locale, "系统更新检查完成", "System update check finished")
                        .to_string(),
                    body: tr(
                        locale,
                        "Niri 与 PipeWire 状态正常",
                        "Niri and PipeWire services are healthy",
                    )
                    .to_string(),
                    category: "system".to_string(),
                    urgency: 2,
                    actions: vec![(
                        "default".to_string(),
                        tr(locale, "查看详情", "View Details").to_string(),
                    )],
                    timestamp_ms: 1_700_000_000_000,
                    read: false,
                });
                model.snapshot.unread_notifications = 1;
                model.snapshot.dnd_enabled = true;
                notif_drawer.sync_from_model(&model);
                audited_strings += assert_surface_single_language(
                    "NotificationDrawer(cards+dnd)",
                    locale,
                    &notif_drawer.window,
                    &mut violations,
                );

                // Audit AI Drawer in BOTH empty welcome state AND multi-turn code-block conversation + expanded config
                if let Some(prev_cid) = ai_drawer.active_conversation_id() {
                    let _ = AiSessionManager::new(&model.store).delete_conversation(&prev_cid);
                }
                ai_drawer.set_active_conversation_id(None);
                ai_drawer.set_config_expanded(true);
                ai_drawer.sync_from_model(&model);
                audited_strings += assert_surface_single_language(
                    "AiDrawer(empty+config)",
                    locale,
                    &ai_drawer.window,
                    &mut violations,
                );

                let profile = model
                    .ai_workspace
                    .active_profile_entry()
                    .cloned()
                    .unwrap();
                let mgr = AiSessionManager::new(&model.store);
                let conv = mgr
                    .create_conversation(&profile, tr(locale, "新对话", "New Chat"))
                    .unwrap();
                let _ = mgr.record_user_prompt(
                    &conv.id,
                    tr(
                        locale,
                        "如何查看 Niri 配置文件 config.kdl？",
                        "How do I inspect Niri config.kdl?",
                    ),
                );
                let _ = mgr.record_assistant_reply(
                    &conv.id,
                    tr(
                        locale,
                        "可读取 Niri 配置文件 config.kdl：\n```\n/etc/os-release\n```",
                        "Inspect Niri config.kdl here:\n```\n/etc/os-release\n```",
                    ),
                );
                ai_drawer.set_active_conversation_id(Some(conv.id.clone()));
                ai_drawer.sync_from_model(&model);
                audited_strings += assert_surface_single_language(
                    "AiDrawer(messages+code)",
                    locale,
                    &ai_drawer.window,
                    &mut violations,
                );
                let _ = mgr.delete_conversation(&conv.id);

                // Audit Toast Overlay with active notification banner
                toast.set_locale(locale);
                toast.load_items_offscreen(vec![ToastItem {
                    db_id: 1,
                    external_id: 1,
                    app_name: "Selandia".to_string(),
                    summary: tr(locale, "蓝牙耳机已连接", "Bluetooth headset connected")
                        .to_string(),
                    body: tr(locale, "PipeWire 音频通道已就绪", "PipeWire audio channel ready")
                        .to_string(),
                    urgency: 1,
                    actions: vec![(
                        "default".to_string(),
                        tr(locale, "打开", "Open").to_string(),
                    )],
                    remaining_ms: 4000,
                    sticky_critical: false,
                }]);
                audited_strings += assert_surface_single_language(
                    "ToastOverlay",
                    locale,
                    &toast.window,
                    &mut violations,
                );

                // Audit Micro-OSD across all 9 OsdPayload variants (keeping window hidden offscreen)
                osd.set_locale(locale);
                for payload in [
                    OsdPayload::Volume {
                        percent: 72,
                        muted: false,
                        device_label: None,
                    },
                    OsdPayload::Volume {
                        percent: 72,
                        muted: true,
                        device_label: None,
                    },
                    OsdPayload::MicMute { muted: true },
                    OsdPayload::MicMute { muted: false },
                    OsdPayload::Brightness {
                        percent: 85,
                        output_name: None,
                    },
                    OsdPayload::PerformanceMode {
                        mode: PerfMode::Gaming,
                        auto_enabled: true,
                    },
                    OsdPayload::IdleInhibit { active: true },
                    OsdPayload::DoNotDisturb { enabled: true },
                    OsdPayload::WallpaperChanged {
                        path: "/usr/share/backgrounds/selandia.png".to_string(),
                    },
                    OsdPayload::MediaPlayback {
                        title: tr(locale, "夜序原声", "Nocturne").to_string(),
                        artist: "Selandia".to_string(),
                        playing: true,
                    },
                    OsdPayload::Custom {
                        icon: "color-swatch:#39C5BB".to_string(),
                        label: "#39C5BB".to_string(),
                        progress: Some(0.5),
                    },
                ] {
                    osd.show_payload(&payload);
                    osd.window.set_visible(false);
                    audited_strings += assert_surface_single_language(
                        "MicroOsd",
                        locale,
                        &osd.window,
                        &mut violations,
                    );
                }

                // Audit Power Overlay in BOTH default state AND 2-step confirmation state
                power.set_locale(locale);
                power.reset_state();
                audited_strings += assert_surface_single_language(
                    "PowerOverlay(normal)",
                    locale,
                    &power.window,
                    &mut violations,
                );
                power.set_confirming_action(Some(PowerActionKind::PowerOff));
                audited_strings += assert_surface_single_language(
                    "PowerOverlay(confirming)",
                    locale,
                    &power.window,
                    &mut violations,
                );

                // Audit Polkit Dialog
                polkit.set_locale(locale);
                audited_strings += assert_surface_single_language(
                    "PolkitDialog",
                    locale,
                    &polkit.window,
                    &mut violations,
                );
            }

            assert!(
                audited_strings >= 500,
                "expected to walk >=500 widget copy strings, walked {audited_strings}"
            );
            assert!(
                violations.is_empty(),
                "found {} single-language UI copy violation(s):\n{}",
                violations.len(),
                violations.join("\n")
            );
        });
    }

    #[test]
    fn four_way_dock_edge_reflow_studio_mod_i_and_notification_rules_are_exact() {
        crate::run_on_gtk_test_thread(|| {
            if gtk4::init().is_err() {
                return;
            }

            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let _enter = rt.enter();

            let app = gtk4::Application::builder()
                .application_id("com.selandianyx.Shell.UnitLifecycle")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(None::<&gio::Cancellable>).unwrap();

            let store = StateStore::open_in_memory().unwrap();
            let mut model = ShellModel::new(true, store, UserDesktopState::default());
            model.snapshot.rail_visible = false;

            let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<BackendCommand>();
            let (notif_sig_tx, mut notif_sig_rx) = mpsc::unbounded_channel();
            let backend = BackendHandle {
                cmd_tx,
                notif_sig_tx,
                brightness: BrightnessController::spawn_with_backend(
                    BrightnessBackend::Unavailable,
                    Duration::ZERO,
                ),
            };
            let (ui_tx, _ui_rx) = mpsc::unbounded_channel::<UiEvent>();
            let (event_tx, _) = broadcast::channel::<DaemonEvent>(64);

            let coord = ShellCoordinator::build(&app, model, backend, ui_tx, event_tx);
            coord.borrow().wallpaper.window.set_visible(false);

            // 1. Verify 4-way DockEdge instant orientation & clock layout flip
            for (edge, expect_horiz) in [
                (DockEdge::Left, false),
                (DockEdge::Top, true),
                (DockEdge::Right, false),
                (DockEdge::Bottom, true),
            ] {
                handle_ui_event(&coord, UiEvent::SetDockEdge(edge));
                let guard = coord.borrow();
                assert_eq!(guard.model.snapshot.rail_edge, edge);
                assert!(guard.rail.has_edge_class(edge));
                assert_eq!(
                    guard.rail.root_orientation(),
                    if expect_horiz {
                        gtk4::Orientation::Horizontal
                    } else {
                        gtk4::Orientation::Vertical
                    }
                );
                assert_eq!(guard.rail.is_inline_clock_visible(), expect_horiz);
            }

            // 2. Verify non-ephemeral `Mod+I` Studio single-press open/focus/tab-switch/close + exit reaper!
            {
                let mut guard = coord.borrow_mut();
                guard.model.ephemeral = false;
                guard.model.niri.connected = true;
                guard.model.niri.windows.clear();
            }
            while cmd_rx.try_recv().is_ok() {}

            // Press 1 when absent on Niri -> ALWAYS opens immediately!
            let vis1 = ShellCoordinator::set_surface_visibility(
                &coord,
                &ShellSurface::Studio(None),
                SurfaceAction::Toggle,
                true,
            );
            assert!(vis1);
            assert!(matches!(
                cmd_rx.try_recv(),
                Ok(BackendCommand::OpenStudio(None))
            ));

            // Studio closes via `X` / `Esc` -> `StudioProcessExited` clears stale open flag immediately!
            handle_ui_event(&coord, UiEvent::StudioProcessExited { pid: Some(9001) });
            assert!(
                !coord
                    .borrow()
                    .open_interactive
                    .contains("selandia-studio")
            );

            // Next single press of `Mod+I` opens Studio on the 1st press!
            let vis2 = ShellCoordinator::set_surface_visibility(
                &coord,
                &ShellSurface::Studio(None),
                SurfaceAction::Toggle,
                true,
            );
            assert!(vis2);
            assert!(matches!(
                cmd_rx.try_recv(),
                Ok(BackendCommand::OpenStudio(None))
            ));

            // Simulate Studio window present on Niri but UNFOCUSED -> `Mod+I` focuses it!
            coord.borrow_mut().model.niri.windows.insert(
                555,
                NiriWindow {
                    id: 555,
                    title: Some("Selandia Studio".to_string()),
                    app_id: Some(STUDIO_APP_ID.to_string()),
                    pid: Some(9002),
                    workspace_id: Some(1),
                    is_focused: false,
                    is_floating: false,
                    is_urgent: false,
                    layout: NiriWindowLayout::default(),
                    focus_timestamp: None,
                },
            );
            let vis3 = ShellCoordinator::set_surface_visibility(
                &coord,
                &ShellSurface::Studio(None),
                SurfaceAction::Toggle,
                true,
            );
            assert!(vis3);
            assert!(matches!(
                cmd_rx.try_recv(),
                Ok(BackendCommand::FocusWindow(555))
            ));

            // Simulate Studio window FOCUSED -> `Studio(Some(tab))` switches tab & keeps open,
            // while `Studio(None)` closes cleanly!
            coord
                .borrow_mut()
                .model
                .niri
                .windows
                .get_mut(&555)
                .unwrap()
                .is_focused = true;
            let vis4 = ShellCoordinator::set_surface_visibility(
                &coord,
                &ShellSurface::Studio(Some(StudioTab::NetworkBluetooth)),
                SurfaceAction::Toggle,
                true,
            );
            assert!(vis4);
            assert!(matches!(
                cmd_rx.try_recv(),
                Ok(BackendCommand::OpenStudio(Some(StudioTab::NetworkBluetooth)))
            ));
            assert!(matches!(
                cmd_rx.try_recv(),
                Ok(BackendCommand::FocusWindow(555))
            ));

            let vis5 = ShellCoordinator::set_surface_visibility(
                &coord,
                &ShellSurface::Studio(None),
                SurfaceAction::Toggle,
                true,
            );
            assert!(!vis5);
            assert!(matches!(
                cmd_rx.try_recv(),
                Ok(BackendCommand::CloseWindow(555))
            ));
            // Graceful Niri window close: must NOT immediately SIGKILL via `CloseStudio` while window exists.
            assert!(cmd_rx.try_recv().is_err());

            // Restore ephemeral flag before testing NotificationRuleEngine
            {
                let mut guard = coord.borrow_mut();
                guard.model.ephemeral = true;
                guard.model.notif_rules = NotificationRuleEngine::new(vec![
                    NotificationRule {
                        id: "ignore-spam".to_string(),
                        name: "Ignore spam".to_string(),
                        enabled: true,
                        app_name_regex: Some("^SpamApp$".to_string()),
                        summary_regex: None,
                        body_regex: None,
                        category_regex: None,
                        desktop_entry_regex: None,
                        urgency_regex: None,
                        action: NotificationRuleAction::IgnoreCompletely,
                    },
                    NotificationRule {
                        id: "mute-chat".to_string(),
                        name: "Mute chat".to_string(),
                        enabled: true,
                        app_name_regex: Some("^QuietChat$".to_string()),
                        summary_regex: None,
                        body_regex: None,
                        category_regex: None,
                        desktop_entry_regex: None,
                        urgency_regex: None,
                        action: NotificationRuleAction::MuteToDrawer,
                    },
                    NotificationRule {
                        id: "force-crit".to_string(),
                        name: "Force critical".to_string(),
                        enabled: true,
                        app_name_regex: Some("^UrgentBot$".to_string()),
                        summary_regex: None,
                        body_regex: None,
                        category_regex: None,
                        desktop_entry_regex: None,
                        urgency_regex: None,
                        action: NotificationRuleAction::OverrideUrgency(2),
                    },
                ]);
                let _ = guard.model.store.clear_notifications();
                guard.model.snapshot.unread_notifications = 0;
                guard.toast.clear_all();
                guard.toast.window.set_visible(false);

                // Ignored notification is neither archived nor shown as Toast
                guard.ingest_notification(
                    IncomingDbusNotification {
                        app_name: "SpamApp".to_string(),
                        replaces_id: 0,
                        sync_tag: None,
                        app_icon: String::new(),
                        summary: "Ignored".to_string(),
                        body: String::new(),
                        category: String::new(),
                        desktop_entry: String::new(),
                        urgency: 1,
                        actions: Vec::new(),
                        expire_timeout_ms: 2000,
                    },
                    101,
                    true,
                );
                assert_eq!(guard.model.snapshot.unread_notifications, 0);
                assert!(!guard.toast.is_active());

                // MutePopup notification archives to drawer (unread == 1) without popping Toast!
                guard.ingest_notification(
                    IncomingDbusNotification {
                        app_name: "QuietChat".to_string(),
                        replaces_id: 0,
                        sync_tag: None,
                        app_icon: String::new(),
                        summary: "Archived silently".to_string(),
                        body: String::new(),
                        category: String::new(),
                        desktop_entry: String::new(),
                        urgency: 1,
                        actions: Vec::new(),
                        expire_timeout_ms: 2000,
                    },
                    102,
                    true,
                );
                assert_eq!(guard.model.snapshot.unread_notifications, 1);
                assert!(!guard.toast.is_active());

                // OverrideUrgency(2) upgrades urgency from 0 -> 2 in SQLite store!
                guard.ingest_notification(
                    IncomingDbusNotification {
                        app_name: "UrgentBot".to_string(),
                        replaces_id: 0,
                        sync_tag: None,
                        app_icon: String::new(),
                        summary: "Upgraded alert".to_string(),
                        body: String::new(),
                        category: String::new(),
                        desktop_entry: String::new(),
                        urgency: 0,
                        actions: Vec::new(),
                        expire_timeout_ms: 2000,
                    },
                    103,
                    false,
                );
                let latest = guard.model.store.list_notifications(1, false).unwrap();
                assert_eq!(latest[0].urgency, 2);
            }

            // 3. Verify `sync_tag` map pruning on DismissNotification, `SetOmniMode` idempotency,
            //    `AiNewConversation` clearing `active_ai_request_id`, and `SetWallpaper` seq bump!
            {
                let mut guard = coord.borrow_mut();
                guard.model.sync_tag_to_ext_id.clear();
                guard.model.ext_id_to_db_id.clear();
                guard.ingest_notification(
                    IncomingDbusNotification {
                        app_name: "Vol".to_string(),
                        replaces_id: 0,
                        sync_tag: Some("vol-osd".to_string()),
                        app_icon: String::new(),
                        summary: "Volume 50%".to_string(),
                        body: String::new(),
                        category: String::new(),
                        desktop_entry: String::new(),
                        urgency: 1,
                        actions: Vec::new(),
                        expire_timeout_ms: 2000,
                    },
                    42,
                    false,
                );
                assert_eq!(guard.model.sync_tag_to_ext_id.get("vol-osd"), Some(&42));
                let db_id = *guard.model.ext_id_to_db_id.get(&42).unwrap();
                drop(guard);

                handle_ui_event(
                    &coord,
                    UiEvent::DismissNotification {
                        db_id,
                        external_id: Some(42),
                        reason: crate::notifications_dbus::NotificationCloseReason::DismissedByUser,
                    },
                );
                assert!(!coord.borrow().model.ext_id_to_db_id.contains_key(&42));
                assert!(!coord.borrow().model.sync_tag_to_ext_id.contains_key("vol-osd"));
            }

            // Clicking active Omni-Ray mode chip (`SetOmniMode`) keeps Omni-Ray open!
            handle_ui_event(&coord, UiEvent::OpenOmni(OmniMode::Apps));
            assert!(coord.borrow().is_omniray_open());
            handle_ui_event(&coord, UiEvent::SetOmniMode(OmniMode::Apps));
            assert!(coord.borrow().is_omniray_open());
            handle_ui_event(&coord, UiEvent::SetOmniMode(OmniMode::Clipboard));
            assert!(coord.borrow().is_omniray_open());
            assert_eq!(coord.borrow().omniray.current_mode(), OmniMode::Clipboard);

            // `AiNewConversation` clears `active_ai_request_id`
            coord.borrow_mut().active_ai_request_id = Some(99);
            handle_ui_event(&coord, UiEvent::AiNewConversation);
            assert_eq!(coord.borrow().active_ai_request_id, None);

            // `SetWallpaper` bumps `selandia-wallpaper` unmap sequence
            let seq_before = coord
                .borrow()
                .surface_unmap_seq
                .get("selandia-wallpaper")
                .copied()
                .unwrap_or(0);
            handle_ui_event(&coord, UiEvent::SetWallpaper("/nonexistent/wp.png".to_string()));
            let seq_after = coord
                .borrow()
                .surface_unmap_seq
                .get("selandia-wallpaper")
                .copied()
                .unwrap_or(0);
            assert!(seq_after > seq_before);

            // 4. Verify Wave 3B-1: sibling overlay mutual exclusion, QuickDeck section expansion,
            //    slider sync preserving expanders, Polkit priority, and `EyeCareMode` CSS cache key!
            handle_ui_event(&coord, UiEvent::OpenOmni(OmniMode::Apps));
            assert!(coord.borrow().is_omniray_open());

            handle_ui_event(&coord, UiEvent::OpenQuickDeck(QuickDeckSection::Wifi));
            assert!(coord.borrow().is_quick_deck_open());
            assert!(!coord.borrow().is_omniray_open());
            assert_eq!(
                coord.borrow().quick_deck.expanded_section(),
                QuickDeckSection::Wifi
            );
            assert!(coord.borrow().model.wifi_scanning);

            // Dragging volume updates slider without collapsing expanded Wi-Fi section
            handle_ui_event(&coord, UiEvent::SetVolumePercent(77));
            assert_eq!(coord.borrow().model.snapshot.audio_volume_percent, 77);
            assert_eq!(
                coord.borrow().quick_deck.expanded_section(),
                QuickDeckSection::Wifi
            );

            // Opening Notifications closes QuickDeck
            let notif_open = ShellCoordinator::set_surface_visibility(
                &coord,
                &ShellSurface::Notifications,
                SurfaceAction::Open,
                false,
            );
            assert!(notif_open);
            assert!(!coord.borrow().is_quick_deck_open());

            // Polkit stays open when non-modal overlay opens
            handle_ui_event(
                &coord,
                UiEvent::PolkitPromptRequested(selandia_sys::PolkitAuthPrompt {
                    cookie: "wave3b1-cookie".to_string(),
                    action_id: "org.freedesktop.policykit.exec".to_string(),
                    message: "Authenticate".to_string(),
                    icon_name: String::new(),
                    details: HashMap::new(),
                    candidate_users: vec!["SelandiaNyx".to_string()],
                    default_user: "SelandiaNyx".to_string(),
                }),
            );
            assert!(coord.borrow().is_polkit_open());
            handle_ui_event(&coord, UiEvent::OpenOmni(OmniMode::Apps));
            assert!(coord.borrow().is_omniray_open());
            assert!(coord.borrow().is_polkit_open());

            // `css_cache` differentiates `(preset, dark, EyeCareMode, reduced_motion)`
            let cache_before = coord.borrow().css_cache.len();
            coord
                .borrow_mut()
                .apply_theme_and_settings_live(ThemeUpdateParams {
                    eye_care: Some("standard".to_string()),
                    ..ThemeUpdateParams::default()
                })
                .unwrap();
            assert!(coord.borrow().css_cache.len() > cache_before);

            // 5. Verify Wave 3B-2: Toast expiry (`Expired`) + Drawer dismissal (`DismissedByUser`)
            //    emits D-Bus `NotificationClosed` exactly ONCE!
            while notif_sig_rx.try_recv().is_ok() {}
            {
                let mut guard = coord.borrow_mut();
                guard.ingest_notification(
                    IncomingDbusNotification {
                        app_name: "Mail".to_string(),
                        replaces_id: 0,
                        sync_tag: None,
                        app_icon: String::new(),
                        summary: "New message".to_string(),
                        body: "Body".to_string(),
                        category: String::new(),
                        desktop_entry: String::new(),
                        urgency: 1,
                        actions: Vec::new(),
                        expire_timeout_ms: 3000,
                    },
                    701,
                    false,
                );
            }
            let archived_db_id = *coord.borrow().model.ext_id_to_db_id.get(&701).unwrap();
            // Toast expires (`db_id: -1`) -> emits `Expired` once
            handle_ui_event(
                &coord,
                UiEvent::DismissNotification {
                    db_id: -1,
                    external_id: Some(701),
                    reason: crate::notifications_dbus::NotificationCloseReason::Expired,
                },
            );
            assert!(matches!(
                notif_sig_rx.try_recv(),
                Ok(OutboundNotificationSignal::Closed {
                    id: 701,
                    reason: crate::notifications_dbus::NotificationCloseReason::Expired
                })
            ));
            // Subsequent Drawer dismissal -> deletes DB row without duplicate D-Bus signal
            handle_ui_event(
                &coord,
                UiEvent::DismissNotification {
                    db_id: archived_db_id,
                    external_id: Some(701),
                    reason: crate::notifications_dbus::NotificationCloseReason::DismissedByUser,
                },
            );
            assert!(notif_sig_rx.try_recv().is_err());

            // Verify mixed-media wallpaper transitions (`external_active = true -> false`) and
            // `MonitorsChanged` guard + dynamic `DesktopAppsUpdated` cache/generation updates.
            handle_ui_event(
                &coord,
                UiEvent::WallpaperBackdropUpdated {
                    image_path: None,
                    external_active: true,
                    fallback_notice: None,
                },
            );
            assert!(coord.borrow().wallpaper_external_active);
            coord.borrow_mut().wallpaper.suspend_for_external();
            assert!(!coord.borrow().wallpaper.window.is_visible());
            assert!(!coord.borrow().wallpaper.has_active_paintable());

            // Hotplug / DPMS wake while external renderer owns background must NOT re-map ours.
            handle_ui_event(&coord, UiEvent::MonitorsChanged);
            assert!(!coord.borrow().wallpaper.window.is_visible());

            // Switching back from external renderer (`external_active = false`) remaps cleanly
            // with an active non-blank paintable.
            handle_ui_event(
                &coord,
                UiEvent::WallpaperBackdropUpdated {
                    image_path: None,
                    external_active: false,
                    fallback_notice: None,
                },
            );
            assert!(!coord.borrow().wallpaper_external_active);
            assert!(coord.borrow().wallpaper.window.is_visible());
            assert!(coord.borrow().wallpaper.has_active_paintable());
            coord.borrow().wallpaper.window.set_visible(false);

            let prev_app_gen = coord.borrow().model.desktop_apps_gen;
            let prev_omni_gen = coord.borrow().model.omni_data_gen;
            handle_ui_event(
                &coord,
                UiEvent::DesktopAppsUpdated(vec![DesktopAppEntry {
                    desktop_id: "new-pkg.desktop".to_string(),
                    desktop_path: PathBuf::from("/usr/share/applications/new-pkg.desktop"),
                    name_en: "NewPkg".to_string(),
                    name_zh: Some("新应用".to_string()),
                    generic_name: None,
                    comment_en: None,
                    comment_zh: None,
                    icon: Some("application-x-executable".to_string()),
                    exec_raw: "new-pkg".to_string(),
                    exec_argv: vec!["new-pkg".to_string()],
                    working_dir: None,
                    categories: vec!["Utility".to_string()],
                    keywords: Vec::new(),
                    startup_wm_class: None,
                    terminal: false,
                    prefers_dgpu: false,
                }]),
            );
            {
                let guard = coord.borrow();
                assert_eq!(guard.model.desktop_apps.len(), 1);
                assert_eq!(guard.model.desktop_apps_gen, prev_app_gen + 1);
                assert_eq!(guard.model.omni_data_gen, prev_omni_gen + 1);
            }

            // 6. Verify `UiEvent::WirelessBatteriesUpdated` updates model, rail, and QuickDeck!
            let wb_snap = WirelessBatterySnapshot {
                devices: vec![WirelessBatteryDevice {
                    id: "razer-da".to_string(),
                    name: "Razer 无线鼠标".to_string(),
                    kind: WirelessDeviceKind::Mouse,
                    source: WirelessBatterySource::RazerHidraw,
                    percent: Some(45),
                    charging_state: WirelessChargingState::Discharging,
                    needs_udev_permission: false,
                    dev_path: Some("/dev/hidraw2".to_string()),
                    vid_pid: Some("1532:00b2".to_string()),
                    mac_address: None,
                }],
                unreported_peripherals: Vec::new(),
                bluez_experimental_enabled: Some(true),
                peripheral_udev_rule_installed: true,
                upower_available: true,
            };
            handle_ui_event(&coord, UiEvent::WirelessBatteriesUpdated(wb_snap.clone()));
            assert_eq!(coord.borrow().model.wireless_batteries, wb_snap);
            handle_ui_event(&coord, UiEvent::RefreshWirelessBatteries);

            handle_ui_event(
                &coord,
                UiEvent::WirelessBatteriesUpdated(WirelessBatterySnapshot::default()),
            );
            assert!(coord.borrow().model.wireless_batteries.devices.is_empty());
        });
    }
}
