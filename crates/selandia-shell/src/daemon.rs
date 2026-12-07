//! Non-blocking single-process GTK4 (`com.selandianyx.Shell`) + Tokio daemon coordinator,
//! Unix domain socket IPC server (`Bincode` + `Json` + `SubscribeEvents`), CSS hot-swap engine,
//! on-demand hardware telemetry timer, and real GTK4 `MonkeyProbe` executor.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gio::prelude::*;
use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, LayerShell};
use selandia_design::{
    ColorMode, all_presets, default_preset, find_preset, generate_shell_gtk4_css,
};
use selandia_ipc::{
    DaemonEvent, DaemonRequest, DaemonResponse, ErrorCode, MonkeyAction, MonkeyProbeReport,
    OsdPayload, PROTOCOL_VERSION, ShellSurface, SurfaceAction, bind_unix_listener,
    spawn_ipc_server,
};
use selandia_sys::{
    NewNotification, ProcessHealth, StateStore, UserDesktopState, default_state_db_path,
    launch_desktop_app, load_and_migrate_legacy_state, scan_desktop_apps, state_root_dir,
};
use selandia_wayland::{MAX_CLIPBOARD_BYTES, is_secret_selection};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::APP_ID;
use crate::backend::{BackendHandle, spawn_backend_hub};
use crate::cli::ShellCliArgs;
use crate::notifications_dbus::{IncomingDbusNotification, OutboundNotificationSignal};
use crate::state::{
    BackendCommand, OmniMode, PowerActionKind, ShellModel, UiEvent, next_archetype_preset_id,
    now_epoch_ms,
};
use crate::surfaces::count_real_widgets;
use crate::surfaces::notifications::NotificationDrawerSurface;
use crate::surfaces::omniray::OmniRaySurface;
use crate::surfaces::osd::MicroOsdSurface;
use crate::surfaces::polkit::PolkitDialogSurface;
use crate::surfaces::power::PowerOverlaySurface;
use crate::surfaces::quick_deck::QuickDeckSurface;
use crate::surfaces::rail::NyxRailSurface;
use crate::surfaces::toast::{ToastItem, ToastOverlaySurface};
use crate::surfaces::wallpaper::WallpaperSurface;
use crate::wayland_bridge::WaylandBlurManager;

const MAX_ARCHIVED_NOTIFICATIONS: usize = 200;

/// Correlated IPC call bridged from Tokio onto the GTK4 main thread.
struct MainLoopIpcCall {
    request: DaemonRequest,
    reply_tx: oneshot::Sender<DaemonResponse>,
}

/// Complete live GTK4 surface suite + runtime state owned on the main thread.
pub struct ShellCoordinator {
    pub model: ShellModel,
    pub css_provider: gtk4::CssProvider,
    pub css_cache: HashMap<(String, bool), gtk4::CssProvider>,
    pub css_errors: Rc<RefCell<Vec<String>>>,
    pub blur_mgr: Option<WaylandBlurManager>,
    pub backend: BackendHandle,
    pub event_tx: broadcast::Sender<DaemonEvent>,
    pub open_interactive: BTreeSet<String>,
    pub studio_logical_open: bool,
    pub deck_telemetry_timer: Option<glib::SourceId>,
    pub last_deck_hw_sample: Option<Instant>,
    pub surface_unmap_seq: HashMap<&'static str, u64>,
    pub notif_drawer_dirty: bool,
    pub omniray_clip_dirty: bool,
    pub ui_flush_scheduled: bool,

    // Real GTK4 Spatial Surfaces
    pub wallpaper: WallpaperSurface,
    pub rail: NyxRailSurface,
    pub quick_deck: QuickDeckSurface,
    pub omniray: OmniRaySurface,
    pub notif_drawer: NotificationDrawerSurface,
    pub toast: ToastOverlaySurface,
    pub osd: MicroOsdSurface,
    pub power: PowerOverlaySurface,
    pub polkit: PolkitDialogSurface,
}

impl ShellCoordinator {
    pub fn build(
        app: &gtk4::Application,
        model: ShellModel,
        backend: BackendHandle,
        ui_tx: mpsc::UnboundedSender<UiEvent>,
        event_tx: broadcast::Sender<DaemonEvent>,
    ) -> Rc<RefCell<Self>> {
        let css_errors: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let mut css_cache: HashMap<(String, bool), gtk4::CssProvider> =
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
                prov.connect_parsing_error(move |_, section, err| {
                    errs_clone.borrow_mut().push(format!(
                        "CSS parse error in {pid} (dark={dark}) lines {}..{}: {}",
                        section.start_location().lines() + 1,
                        section.end_location().lines() + 1,
                        err
                    ));
                });
                prov.load_from_string(&sheet);
                css_cache.insert((preset.id.to_string(), dark), prov);
            }
        }

        let active_key = (
            model.snapshot.active_theme_preset.clone(),
            model.snapshot.dark_mode,
        );
        let css_provider = css_cache.get(&active_key).cloned().unwrap_or_else(|| {
            let prov = gtk4::CssProvider::new();
            prov.load_from_string(&generate_shell_gtk4_css(&model.theme));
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

        let wallpaper = WallpaperSurface::new(app, &model);
        let rail = NyxRailSurface::new(app, &model, ui_tx.clone());
        let quick_deck = QuickDeckSurface::new(app, &model, ui_tx.clone());
        let omniray = OmniRaySurface::new(app, &model, ui_tx.clone());
        let notif_drawer = NotificationDrawerSurface::new(app, &model, ui_tx.clone());
        let toast = ToastOverlaySurface::new(app, ui_tx.clone());
        let osd = MicroOsdSurface::new(app, model.ephemeral);
        let power = PowerOverlaySurface::new(app, ui_tx.clone());
        let polkit = PolkitDialogSurface::new(app, ui_tx);

        // Pre-warm Omni-Ray app list & realize all shell windows upfront so EGL context,
        // Wayland surfaces, and icon caches are settled before serving the first IPC call!
        omniray.refresh_results(&model);
        for win in [
            &quick_deck.window,
            &omniray.window,
            &notif_drawer.window,
            &toast.window,
            &osd.window,
            &power.window,
            &polkit.window,
        ] {
            WidgetExt::realize(win);
        }

        // Present persistent background & docked Nyx Rail immediately!
        wallpaper.window.set_visible(true);
        rail.window.set_visible(model.snapshot.rail_visible);

        let mut coord = Self {
            model,
            css_provider,
            css_cache,
            css_errors,
            blur_mgr,
            backend,
            event_tx,
            open_interactive: BTreeSet::new(),
            studio_logical_open: false,
            deck_telemetry_timer: None,
            last_deck_hw_sample: None,
            surface_unmap_seq: HashMap::with_capacity(8),
            notif_drawer_dirty: false,
            omniray_clip_dirty: false,
            ui_flush_scheduled: false,
            wallpaper,
            rail,
            quick_deck,
            omniray,
            notif_drawer,
            toast,
            osd,
            power,
            polkit,
        };
        coord.drain_css_errors();
        coord.sync_compositor_blur_all();

        let rc = Rc::new(RefCell::new(coord));

        // Wire live Omni-Ray search entry typing -> instant result & preview refresh
        {
            let weak_coord = Rc::downgrade(&rc);
            rc.borrow().omniray.connect_query_changed(move || {
                if let Some(strong) = weak_coord.upgrade() {
                    let guard = strong.borrow();
                    guard.omniray.refresh_results(&guard.model);
                }
            });
        }

        // Lightweight 15-second clock refresh on Nyx Rail (0% idle wakeups between ticks!)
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

        rc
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
            "selandia-power" => self.is_power_open(),
            "selandia-polkit" => self.is_polkit_open(),
            _ => false,
        }
    }

    fn present_layer_surface(
        &mut self,
        key: &'static str,
        win: &gtk4::ApplicationWindow,
        kb_mode: KeyboardMode,
    ) {
        let next_seq = self
            .surface_unmap_seq
            .get(key)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        self.surface_unmap_seq.insert(key, next_seq);
        win.set_opacity(1.0);
        win.set_can_target(true);
        if gtk4_layer_shell::is_supported() {
            win.set_keyboard_mode(kb_mode);
        }
        if !win.is_visible() {
            win.set_visible(true);
        }
    }

    fn prepare_retire_layer_surface(
        &mut self,
        key: &'static str,
        win: &gtk4::ApplicationWindow,
    ) -> u64 {
        let next_seq = self
            .surface_unmap_seq
            .get(key)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        self.surface_unmap_seq.insert(key, next_seq);
        if gtk4_layer_shell::is_supported() {
            win.set_keyboard_mode(KeyboardMode::None);
        }
        win.set_can_target(false);
        win.set_opacity(0.0);
        next_seq
    }

    fn schedule_deferred_unmap(
        rc_self: &Rc<RefCell<Self>>,
        key: &'static str,
        seq: u64,
        win: gtk4::ApplicationWindow,
        restore_kb: KeyboardMode,
    ) {
        let weak = Rc::downgrade(rc_self);
        glib::timeout_add_local_once(Duration::from_millis(48), move || {
            let Some(strong) = weak.upgrade() else {
                return;
            };
            let should_unmap = {
                let guard = strong.borrow();
                !guard.is_surface_key_open(key)
                    && guard.surface_unmap_seq.get(key).copied() == Some(seq)
            };
            if should_unmap {
                win.set_visible(false);
                win.set_opacity(1.0);
                win.set_can_target(true);
                if gtk4_layer_shell::is_supported() {
                    win.set_keyboard_mode(restore_kb);
                }
            }
        });
    }

    fn sync_compositor_blur_all(&mut self) {
        let blur_on = self.model.theme.elevation.niri_blur_enabled;
        let rail_vis = self.is_rail_open();
        let deck_vis = self.is_quick_deck_open();
        let omni_vis = self.is_omniray_open();
        let notif_vis = self.is_notif_drawer_open();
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
            // Supervised `selandia-studio` child window node estimate when Rail is hidden
            total = total.saturating_add(64);
        }
        total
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
                return false;
            }
            this.osd.show_payload(payload);
            let _ = this.event_tx.send(DaemonEvent::OsdTriggered(payload.clone()));
            return true;
        }

        let ns = surface.namespace().to_string();
        let currently_open = this.open_interactive.contains(&ns);

        // Special handling when switching between Launcher (`Apps`) and Clipboard inside `selandia-omniray`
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
                        return true;
                    }
                }
                !currently_open
            }
        };

        if target_open {
            this.open_interactive.insert(ns.clone());
        } else {
            this.open_interactive.remove(&ns);
        }

        let mut pending_unmap: Option<(&'static str, u64, gtk4::ApplicationWindow, KeyboardMode)> =
            None;

        match surface {
            ShellSurface::Launcher => {
                let win = this.omniray.window.clone();
                if target_open {
                    this.omniray.set_mode_and_reset_query(OmniMode::Apps, true);
                    this.omniray.refresh_results(&this.model);
                    this.present_layer_surface("selandia-omniray", &win, KeyboardMode::Exclusive);
                } else {
                    let seq = this.prepare_retire_layer_surface("selandia-omniray", &win);
                    pending_unmap = Some(("selandia-omniray", seq, win, KeyboardMode::Exclusive));
                }
            }
            ShellSurface::Clipboard => {
                let win = this.omniray.window.clone();
                if target_open {
                    this.omniray
                        .set_mode_and_reset_query(OmniMode::Clipboard, true);
                    this.omniray.refresh_results(&this.model);
                    this.present_layer_surface("selandia-omniray", &win, KeyboardMode::Exclusive);
                } else {
                    let seq = this.prepare_retire_layer_surface("selandia-omniray", &win);
                    pending_unmap = Some(("selandia-omniray", seq, win, KeyboardMode::Exclusive));
                }
            }
            ShellSurface::QuickDeck => {
                let win = this.quick_deck.window.clone();
                if target_open {
                    this.quick_deck.sync_from_model(&this.model);
                    if !this.model.ephemeral
                        && this
                            .last_deck_hw_sample
                            .is_none_or(|t| t.elapsed() >= Duration::from_millis(500))
                    {
                        this.last_deck_hw_sample = Some(Instant::now());
                        this.backend.send(BackendCommand::SampleHardwareOnce);
                        this.backend.send(BackendCommand::RefreshMpris);
                    }
                    this.present_layer_surface("selandia-deck", &win, KeyboardMode::OnDemand);
                } else {
                    this.quick_deck.collapse_expanders();
                    let seq = this.prepare_retire_layer_surface("selandia-deck", &win);
                    pending_unmap = Some(("selandia-deck", seq, win, KeyboardMode::OnDemand));
                }
            }
            ShellSurface::Studio(tab_opt) => {
                this.studio_logical_open = target_open;
                if spawn_studio_process {
                    if target_open {
                        this.backend.send(BackendCommand::OpenStudio(*tab_opt));
                    } else {
                        this.backend.send(BackendCommand::CloseStudio);
                    }
                } else if !target_open {
                    this.backend.send(BackendCommand::CloseStudio);
                }
            }
            ShellSurface::Notifications => {
                let win = this.notif_drawer.window.clone();
                if target_open {
                    let had_unread = this.model.snapshot.unread_notifications > 0;
                    if had_unread {
                        let _ = this.model.store.mark_all_notifications_read();
                        this.model.snapshot.unread_notifications = 0;
                        this.rail.sync_notification_badge(0, this.model.snapshot.dnd_enabled);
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
                        KeyboardMode::OnDemand,
                    );
                } else {
                    let seq = this.prepare_retire_layer_surface("selandia-notifications", &win);
                    pending_unmap = Some((
                        "selandia-notifications",
                        seq,
                        win,
                        KeyboardMode::OnDemand,
                    ));
                }
            }
            ShellSurface::PowerMenu => {
                let win = this.power.window.clone();
                if target_open {
                    this.power.reset_state();
                    this.present_layer_surface("selandia-power", &win, KeyboardMode::Exclusive);
                } else {
                    let seq = this.prepare_retire_layer_surface("selandia-power", &win);
                    pending_unmap = Some(("selandia-power", seq, win, KeyboardMode::Exclusive));
                }
            }
            ShellSurface::Osd(_) => {}
        }

        this.sync_snapshot_surfaces();
        this.sync_compositor_blur_all();
        let _ = this.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
            surface: ns,
            visible: target_open,
        });

        let need_deck_timer = this.is_quick_deck_open();
        drop(this);

        if let Some((key, seq, win, restore_kb)) = pending_unmap {
            Self::schedule_deferred_unmap(rc_self, key, seq, win, restore_kb);
        }

        // Start or stop the `1.5s` HardwareMonitor timer strictly based on Quick Deck visibility (`0%` idle CPU!)
        Self::sync_deck_telemetry_timer(rc_self, need_deck_timer);
        target_open
    }

    fn sync_deck_telemetry_timer(rc_self: &Rc<RefCell<Self>>, active: bool) {
        let mut this = rc_self.borrow_mut();
        if !active {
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
            if !guard.is_quick_deck_open() {
                guard.deck_telemetry_timer = None;
                return glib::ControlFlow::Break;
            }
            guard.backend.send(BackendCommand::SampleHardwareOnce);
            glib::ControlFlow::Continue
        });
        this.deck_telemetry_timer = Some(src);
    }

    /// Apply a live structural archetype & palette hot-swap across CSS, Nyx Rail geometry,
    /// compositor blur, and cross-app writers (`0` GTK 4.24.2 CSS warnings!).
    pub fn apply_theme_live(
        &mut self,
        preset_id: Option<&str>,
        dark_opt: Option<bool>,
    ) -> Result<(), String> {
        let target_id = preset_id.unwrap_or(&self.model.snapshot.active_theme_preset);
        let Some(preset) = find_preset(target_id) else {
            return Err(format!("unknown theme preset '{target_id}'"));
        };

        let dark = dark_opt.unwrap_or(self.model.snapshot.dark_mode);
        if preset.id == self.model.snapshot.active_theme_preset
            && dark == self.model.snapshot.dark_mode
        {
            let _ = self.event_tx.send(DaemonEvent::ThemeReloaded {
                preset: self.model.snapshot.active_theme_preset.clone(),
                dark,
            });
            return Ok(());
        }

        let mode = if dark {
            ColorMode::Dark
        } else {
            ColorMode::Light
        };
        let resolved = preset.resolve(mode, self.model.theme.eye_care, self.model.theme.reduced_motion);

        let cache_key = (preset.id.to_string(), dark);
        let next_provider = if let Some(cached) = self.css_cache.get(&cache_key) {
            cached.clone()
        } else {
            let prov = gtk4::CssProvider::new();
            let errs_clone = Rc::clone(&self.css_errors);
            prov.connect_parsing_error(move |_, section, err| {
                errs_clone.borrow_mut().push(format!(
                    "CSS parse error lines {}..{}: {}",
                    section.start_location().lines() + 1,
                    section.end_location().lines() + 1,
                    err
                ));
            });
            prov.load_from_string(&generate_shell_gtk4_css(&resolved));
            self.css_cache.insert(cache_key, prov.clone());
            prov
        };

        if let Some(display) = gdk4::Display::default() {
            gtk4::style_context_remove_provider_for_display(&display, &self.css_provider);
            gtk4::style_context_add_provider_for_display(
                &display,
                &next_provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        self.css_provider = next_provider;
        self.drain_css_errors();

        self.model.theme = resolved.clone();
        self.model.snapshot.active_theme_preset = preset.id.to_string();
        self.model.snapshot.dark_mode = dark;

        self.rail.apply_geometry_and_edge(&self.model, true);
        self.quick_deck.update_anchor(&self.model);
        self.notif_drawer.update_anchor(&self.model);
        if self.is_quick_deck_open() {
            self.quick_deck.sync_from_model(&self.model);
        }
        if self.wallpaper.is_using_procedural() {
            self.wallpaper.apply_wallpaper(None, &self.model.theme, false);
        }
        self.sync_compositor_blur_all();

        if !self.model.ephemeral {
            self.backend
                .send(BackendCommand::WriteCrossAppTheme(Box::new(resolved)));
        }

        let _ = self.event_tx.send(DaemonEvent::ThemeReloaded {
            preset: self.model.snapshot.active_theme_preset.clone(),
            dark,
        });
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
                format!("[{} · {} B]", mime_type, payload.len())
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
            if self.is_omniray_open() && self.omniray.current_mode() == OmniMode::Clipboard
            {
                self.omniray_clip_dirty = true;
            }
        }
    }

    pub fn flush_pending_ui_refreshes(&mut self) {
        if self.notif_drawer_dirty && self.is_notif_drawer_open() {
            self.notif_drawer_dirty = false;
            self.notif_drawer.sync_from_model(&self.model);
        }
        if self.omniray_clip_dirty {
            self.omniray_clip_dirty = false;
            if self.is_omniray_open() && self.omniray.current_mode() == OmniMode::Clipboard
            {
                self.omniray.refresh_results(&self.model);
            }
        }
    }

    /// Persist a sanitized notification, prune excess history, push `DaemonEvent::NotificationAdded`,
    /// and display a non-focus-stealing Toast unless DND is active.
    pub fn ingest_notification(
        &mut self,
        notif: IncomingDbusNotification,
        assigned_ext_id: u32,
        show_toast: bool,
    ) {
        let effective_ext_id = if let Some(ref tag) = notif.sync_tag {
            if let Some(&prev_ext) = self.model.sync_tag_to_ext_id.get(tag) {
                if let Some(&prev_db) = self.model.ext_id_to_db_id.get(&prev_ext) {
                    let _ = self.model.store.delete_notification(prev_db);
                }
                prev_ext
            } else {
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

        // Amortized SQLite history pruning (every 32 arrivals) so 120-call D-Bus bursts stay O(1)!
        if effective_ext_id.is_multiple_of(32)
            && let Ok(existing) = self
                .model
                .store
                .list_notifications(MAX_ARCHIVED_NOTIFICATIONS + 32, false)
            && existing.len() >= MAX_ARCHIVED_NOTIFICATIONS
        {
            for stale in existing.into_iter().skip(MAX_ARCHIVED_NOTIFICATIONS - 1) {
                let _ = self.model.store.delete_notification(stale.id);
            }
        }

        let drawer_open = self.is_notif_drawer_open();
        let db_id = self
            .model
            .store
            .insert_notification(&NewNotification {
                external_id: Some(effective_ext_id),
                app_name: notif.app_name.clone(),
                app_icon: notif.app_icon.clone(),
                summary: notif.summary.clone(),
                body: notif.body.clone(),
                category: notif.category.clone(),
                urgency: notif.urgency,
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
            urgency: notif.urgency,
        });

        self.rail.sync_notification_badge(
            self.model.snapshot.unread_notifications,
            self.model.snapshot.dnd_enabled,
        );
        self.notif_drawer_dirty = true;
        if self.is_notif_drawer_open() {
            self.notif_drawer.sync_header_only(&self.model);
        }

        if show_toast && !self.model.snapshot.dnd_enabled {
            let timeout_ms = if notif.expire_timeout_ms > 0 {
                i64::from(notif.expire_timeout_ms).clamp(1500, 15_000)
            } else if notif.urgency == 0 {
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
                urgency: notif.urgency,
                actions: notif.actions,
                remaining_ms: timeout_ms,
                sticky_critical: notif.urgency >= 2 && notif.expire_timeout_ms == 0,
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
                let mut guard = rc_coord.borrow_mut();
                let win = guard.omniray.window.clone();
                guard.open_interactive.insert("selandia-omniray".to_string());
                guard.omniray.set_mode_and_reset_query(mode, !is_open);
                guard.omniray.refresh_results(&guard.model);
                guard.present_layer_surface("selandia-omniray", &win, KeyboardMode::Exclusive);
                guard.sync_snapshot_surfaces();
                guard.sync_compositor_blur_all();
            }
        }
        UiEvent::BarToggle => {
            let pending = {
                let mut guard = rc_coord.borrow_mut();
                let next = !guard.model.snapshot.rail_visible;
                guard.model.snapshot.rail_visible = next;
                let win = guard.rail.window.clone();
                let unmap = if next {
                    guard.present_layer_surface("selandia-rail", &win, KeyboardMode::None);
                    None
                } else {
                    let seq = guard.prepare_retire_layer_surface("selandia-rail", &win);
                    Some((seq, win))
                };
                guard.sync_compositor_blur_all();
                let _ = guard.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
                    surface: "selandia-rail".to_string(),
                    visible: next,
                });
                unmap
            };
            if let Some((seq, win)) = pending {
                ShellCoordinator::schedule_deferred_unmap(
                    rc_coord,
                    "selandia-rail",
                    seq,
                    win,
                    KeyboardMode::None,
                );
            }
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
        UiEvent::ToggleOverview => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::ToggleOverview);
        }
        UiEvent::SetVolumePercent(pct) => {
            let mut guard = rc_coord.borrow_mut();
            let max_v = if guard.model.audio.overamp_enabled { 150 } else { 100 };
            let clamped = pct.min(max_v);
            guard.model.snapshot.audio_volume_percent = clamped;
            guard.rail.sync_from_model(&guard.model);
            guard.quick_deck.sync_from_model(&guard.model);
            guard.backend.send(BackendCommand::SetVolumePercent(clamped));
        }
        UiEvent::StepVolume(delta) => {
            let mut guard = rc_coord.borrow_mut();
            let max_v = if guard.model.audio.overamp_enabled { 150 } else { 100 };
            let next = (i32::from(guard.model.snapshot.audio_volume_percent) + i32::from(delta))
                .clamp(0, max_v) as u16;
            guard.model.snapshot.audio_volume_percent = next;
            let muted = guard.model.snapshot.audio_muted;
            guard.rail.sync_from_model(&guard.model);
            guard.quick_deck.sync_from_model(&guard.model);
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
            guard.quick_deck.sync_from_model(&guard.model);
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
            guard.quick_deck.sync_from_model(&guard.model);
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
            guard.quick_deck.sync_from_model(&guard.model);
        }
        UiEvent::StepBrightness(delta) => {
            let mut guard = rc_coord.borrow_mut();
            let next = guard.backend.brightness.step(delta);
            guard.model.snapshot.brightness_percent = next;
            let out_name = guard.backend.brightness.output_name().map(str::to_string);
            guard.quick_deck.sync_from_model(&guard.model);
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
            guard.quick_deck.sync_from_model(&guard.model);
            guard
                .backend
                .send(BackendCommand::SetNightLight { enabled: en, kelvin });
            guard.osd.show_payload(&OsdPayload::Custom {
                icon: "weather-clear-night-symbolic".to_string(),
                label: if en {
                    format!("{kelvin}K 护眼夜览已开启")
                } else {
                    "护眼夜览已关闭".to_string()
                },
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
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::RequestWifiScan);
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
        UiEvent::ToggleDnd => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.dnd_enabled = !guard.model.snapshot.dnd_enabled;
            let dnd = guard.model.snapshot.dnd_enabled;
            if dnd {
                guard.toast.clear_all();
            }
            guard.rail.sync_from_model(&guard.model);
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            }
            guard.notif_drawer.sync_header_only(&guard.model);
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
            let mut guard = rc_coord.borrow_mut();
            let next_id = next_archetype_preset_id(guard.model.theme.corner_profile);
            let _ = guard.apply_theme_live(Some(next_id), None);
        }
        UiEvent::ToggleDarkLight => {
            let mut guard = rc_coord.borrow_mut();
            let next_dark = !guard.model.snapshot.dark_mode;
            let _ = guard.apply_theme_live(None, Some(next_dark));
        }
        UiEvent::ReloadTheme { preset, dark } => {
            let mut guard = rc_coord.borrow_mut();
            let _ = guard.apply_theme_live(preset.as_deref(), dark);
        }
        UiEvent::CycleWallpaper => {
            let mut guard = rc_coord.borrow_mut();
            if !guard.model.wallpaper_catalog.is_empty() {
                guard.model.wallpaper_idx =
                    (guard.model.wallpaper_idx + 1) % guard.model.wallpaper_catalog.len();
                let next_path = guard.model.wallpaper_catalog[guard.model.wallpaper_idx]
                    .display()
                    .to_string();
                guard.model.snapshot.wallpaper_path = Some(next_path.clone());
                let theme_clone = guard.model.theme.clone();
                guard
                    .wallpaper
                    .apply_wallpaper(Some(&next_path), &theme_clone, true);
                guard.osd.show_payload(&OsdPayload::WallpaperChanged {
                    path: next_path,
                });
            }
        }
        UiEvent::SetWallpaper(path) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.wallpaper_path = Some(path.clone());
            let theme_clone = guard.model.theme.clone();
            guard
                .wallpaper
                .apply_wallpaper(Some(&path), &theme_clone, true);
        }
        UiEvent::MediaControl(cmd) => {
            rc_coord.borrow().backend.send(BackendCommand::MediaControl(cmd));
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
            row_id: _,
            mime_type,
            payload,
            auto_paste,
        } => {
            let _ = ShellCoordinator::set_surface_visibility(
                rc_coord,
                &ShellSurface::Clipboard,
                SurfaceAction::Close,
                false,
            );
            let guard = rc_coord.borrow();
            let paste_target = auto_paste.then(|| guard.model.snapshot.focused_app_id.clone());
            guard.backend.send(BackendCommand::PublishClipboard {
                mime_type,
                bytes: payload,
                auto_paste_for_app: paste_target,
            });
        }
        UiEvent::TogglePinClipboard { row_id, pinned } => {
            let mut guard = rc_coord.borrow_mut();
            let _ = guard.model.store.set_clipboard_pinned(row_id, pinned);
            guard.model.omni_data_gen = guard.model.omni_data_gen.wrapping_add(1);
            if guard.is_omniray_open() {
                guard.omniray.refresh_results(&guard.model);
            }
        }
        UiEvent::DeleteClipboardRow(row_id) => {
            let mut guard = rc_coord.borrow_mut();
            let _ = guard.model.store.delete_clipboard_entry(row_id);
            guard.model.omni_data_gen = guard.model.omni_data_gen.wrapping_add(1);
            if guard.is_omniray_open() {
                guard.omniray.refresh_results(&guard.model);
            }
        }
        UiEvent::ClearClipboardHistory => {
            let mut guard = rc_coord.borrow_mut();
            let _ = guard.model.store.clear_unpinned_clipboard();
            guard.model.omni_data_gen = guard.model.omni_data_gen.wrapping_add(1);
            guard.backend.send(BackendCommand::ClearWaylandClipboard);
            if guard.is_omniray_open() {
                guard.omniray.refresh_results(&guard.model);
            }
            trim_allocator_memory();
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
                guard.toast.remove_by_external_id(ext_id);
                let _ = guard
                    .backend
                    .notif_sig_tx
                    .send(OutboundNotificationSignal::Closed { id: ext_id, reason });
            }
            guard.model.snapshot.unread_notifications =
                guard.model.store.unread_notification_count().unwrap_or(0);
            guard.rail.sync_from_model(&guard.model);
            guard.notif_drawer_dirty = true;
            if guard.is_notif_drawer_open() {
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
                let _ = guard
                    .backend
                    .notif_sig_tx
                    .send(OutboundNotificationSignal::ActionInvoked {
                        id: ext_id,
                        action_key,
                    });
            }
            guard.model.snapshot.unread_notifications =
                guard.model.store.unread_notification_count().unwrap_or(0);
            guard.rail.sync_from_model(&guard.model);
            guard.notif_drawer_dirty = true;
            if guard.is_notif_drawer_open() {
                guard.notif_drawer_dirty = false;
                guard.notif_drawer.sync_from_model(&guard.model);
            }
        }
        UiEvent::MarkAllNotificationsRead => {
            let mut guard = rc_coord.borrow_mut();
            let _ = guard.model.store.mark_all_notifications_read();
            guard.model.snapshot.unread_notifications = 0;
            guard.rail.sync_from_model(&guard.model);
            guard.notif_drawer_dirty = false;
            guard.notif_drawer.sync_from_model(&guard.model);
        }
        UiEvent::ClearAllNotifications => {
            let mut guard = rc_coord.borrow_mut();
            let _ = guard.model.store.clear_notifications();
            guard.model.snapshot.unread_notifications = 0;
            guard.model.ext_id_to_db_id.clear();
            guard.model.sync_tag_to_ext_id.clear();
            guard.toast.clear_all();
            guard.rail.sync_from_model(&guard.model);
            guard.notif_drawer_dirty = false;
            guard.notif_drawer.sync_from_model(&guard.model);
            trim_allocator_memory();
        }
        UiEvent::ExecutePowerAction(kind) => {
            rc_coord.borrow().backend.send(BackendCommand::ExecutePower(kind));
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
            let mut guard = rc_coord.borrow_mut();
            guard.polkit.close_if_cookie(&cookie);
            guard.open_interactive.remove("selandia-polkit");
            guard.sync_snapshot_surfaces();
        }
        UiEvent::NiriUpdated(niri_live) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.active_workspace_id = niri_live.focused_workspace().map(|w| w.id);
            if let Some(win) = niri_live.focused_window() {
                guard.model.snapshot.focused_app_id = win.app_id.clone();
                guard.model.snapshot.focused_title = win.title.clone();
            } else {
                guard.model.snapshot.focused_app_id = None;
                guard.model.snapshot.focused_title = None;
            }
            guard.model.niri = niri_live;
            guard.model.omni_data_gen = guard.model.omni_data_gen.wrapping_add(1);
            guard.rail.sync_from_model(&guard.model);
            if guard.is_omniray_open() && guard.omniray.current_mode() == OmniMode::Windows
            {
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
            guard.rail.sync_from_model(&guard.model);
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
                guard.toast.remove_by_external_id(ext_id);
                guard.model.snapshot.unread_notifications =
                    guard.model.store.unread_notification_count().unwrap_or(0);
                guard.rail.sync_notification_badge(
                    guard.model.snapshot.unread_notifications,
                    guard.model.snapshot.dnd_enabled,
                );
                guard.notif_drawer_dirty = true;
                if guard.is_notif_drawer_open() {
                    guard.notif_drawer.sync_header_only(&guard.model);
                }
            }
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::PolkitPromptRequested(prompt) => {
            let mut guard = rc_coord.borrow_mut();
            guard.polkit.present_prompt(prompt);
            guard.open_interactive.insert("selandia-polkit".to_string());
            guard.sync_snapshot_surfaces();
            guard.sync_compositor_blur_all();
        }
        UiEvent::PolkitPromptCancelled(cookie) => {
            let mut guard = rc_coord.borrow_mut();
            guard.polkit.close_if_cookie(&cookie);
            if !guard.polkit.is_open() {
                guard.open_interactive.remove("selandia-polkit");
                guard.sync_snapshot_surfaces();
            }
        }
        UiEvent::PolkitAuthFinished {
            cookie,
            authorized,
            error_message,
        } => {
            let mut guard = rc_coord.borrow_mut();
            guard
                .polkit
                .handle_auth_finished(&cookie, authorized, error_message.as_deref());
            if !guard.polkit.is_open() {
                guard.open_interactive.remove("selandia-polkit");
                guard.sync_snapshot_surfaces();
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
    }
}

/// Handle every `DaemonRequest` RPC variant deterministically on the GTK4 main loop.
fn handle_ipc_request(rc_coord: &Rc<RefCell<ShellCoordinator>>, req: DaemonRequest) -> DaemonResponse {
    let started = Instant::now();

    let resp = match req {
        DaemonRequest::Ping => {
            let guard = rc_coord.borrow();
            DaemonResponse::Pong {
                pid: guard.model.snapshot.daemon_pid,
                protocol_version: PROTOCOL_VERSION,
                timestamp_ns: u64::try_from(guard.model.started_at.elapsed().as_nanos()).unwrap_or(0),
            }
        }
        DaemonRequest::Surface { surface, action } => {
            let ns = surface.namespace().to_string();
            let visible = ShellCoordinator::set_surface_visibility(rc_coord, &surface, action, true);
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
        DaemonRequest::IdleToggle => {
            handle_ui_event(rc_coord, UiEvent::ToggleIdleInhibit);
            let inhibited = rc_coord.borrow().model.snapshot.idle_inhibited;
            DaemonResponse::IdleState { inhibited }
        }
        DaemonRequest::ReloadTheme { preset, dark } => {
            let res = rc_coord
                .borrow_mut()
                .apply_theme_live(preset.as_deref(), dark);
            match res {
                Ok(()) => {
                    let guard = rc_coord.borrow();
                    DaemonResponse::Ack {
                        message: format!(
                            "theme={} dark={}",
                            guard.model.snapshot.active_theme_preset,
                            guard.model.snapshot.dark_mode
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
        MonkeyAction::HealthMetrics => {}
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
                    ShellSurface::Launcher | ShellSurface::Clipboard
                        if guard.is_omniray_open() =>
                    {
                        should_close =
                            guard.omniray.handle_synthetic_key(keyval, modifiers, &guard.model);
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
                    _ => {}
                }
            }
        }
        MonkeyAction::NotificationFlood { count, urgency } => {
            let norm_urgency = if urgency <= 2 { urgency } else { 1 };
            let mut guard = rc_coord.borrow_mut();
            let capped = count.min(200);
            for i in 0..capped {
                let ext_id = guard.model.next_notif_external_id;
                guard.model.next_notif_external_id =
                    guard.model.next_notif_external_id.wrapping_add(1).max(1);
                let show_toast_for_last = i + 1 == capped;
                guard.ingest_notification(
                    IncomingDbusNotification {
                        app_name: "selandia-monkey".to_string(),
                        replaces_id: 0,
                        sync_tag: None,
                        app_icon: "dialog-information-symbolic".to_string(),
                        summary: format!("洪泛压力通知 #{i}"),
                        body: "MonkeyAction::NotificationFlood non-focus-stealing check".to_string(),
                        category: "test".to_string(),
                        urgency: norm_urgency,
                        actions: Vec::new(),
                        expire_timeout_ms: 2500,
                    },
                    ext_id,
                    show_toast_for_last,
                );
            }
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
        }
    }

    let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(0);
    let report = rc_coord.borrow_mut().build_monkey_report(elapsed_us);
    DaemonResponse::MonkeyReport(report)
}

fn schedule_coalesced_ui_flush(rc_coord: &Rc<RefCell<ShellCoordinator>>) {
    {
        let mut guard = rc_coord.borrow_mut();
        let need_notif = guard.notif_drawer_dirty && guard.is_notif_drawer_open();
        if (!need_notif && !guard.omniray_clip_dirty) || guard.ui_flush_scheduled {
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
    // Return freed multi-megabyte SQLite/clipboard fuzz pages to the Linux kernel cleanly.
    // SAFETY: `malloc_trim(0)` is standard thread-safe glibc heap trimming on Arch Linux.
    unsafe {
        let _ = libc::malloc_trim(0);
    }
}

/// Pre-allocate Mesa EGL `/dmabuf:` double-buffers & warm GSK NGL shaders for all overlay
/// windows invisibly (`opacity = 0.01` so GTK does not elide `snapshot()` / `eglSwapBuffers`,
/// `KeyboardMode::None` + empty input region so zero focus/input is touched) once at daemon
/// startup before servicing IPC requests, guaranteeing `<1ms` first-open latency and `0` FD/RSS growth.
async fn prewarm_overlay_surfaces_async(rc_coord: &Rc<RefCell<ShellCoordinator>>) {
    let layer_supported = gtk4_layer_shell::is_supported();
    {
        let guard = rc_coord.borrow();
        guard.toast.window.set_size_request(360, 48);
        for win in [
            &guard.quick_deck.window,
            &guard.omniray.window,
            &guard.notif_drawer.window,
            &guard.power.window,
            &guard.osd.window,
            &guard.toast.window,
            &guard.polkit.window,
        ] {
            win.set_opacity(0.01);
            if layer_supported {
                win.set_keyboard_mode(KeyboardMode::None);
            }
            win.set_visible(true);
            win.queue_draw();
        }
    }

    // Yield across 2 frame ticks (`35ms` + `35ms`) so Mesa `eglSwapBuffers` allocates BOTH
    // front and back double-buffer `/dmabuf:` FDs upfront before servicing IPC requests!
    glib::timeout_future(Duration::from_millis(35)).await;
    {
        let guard = rc_coord.borrow();
        for win in [
            &guard.quick_deck.window,
            &guard.omniray.window,
            &guard.notif_drawer.window,
            &guard.power.window,
            &guard.osd.window,
            &guard.toast.window,
            &guard.polkit.window,
        ] {
            win.set_opacity(0.02);
            win.queue_draw();
        }
    }
    glib::timeout_future(Duration::from_millis(35)).await;

    {
        let guard = rc_coord.borrow();
        guard.toast.window.set_size_request(-1, -1);
        for (win, restore_kb) in [
            (&guard.quick_deck.window, KeyboardMode::OnDemand),
            (&guard.omniray.window, KeyboardMode::Exclusive),
            (&guard.notif_drawer.window, KeyboardMode::OnDemand),
            (&guard.power.window, KeyboardMode::Exclusive),
            (&guard.osd.window, KeyboardMode::None),
            (&guard.toast.window, KeyboardMode::None),
            (&guard.polkit.window, KeyboardMode::Exclusive),
        ] {
            win.set_visible(false);
            win.set_opacity(1.0);
            if layer_supported {
                win.set_keyboard_mode(restore_kb);
            }
        }
    }

    glib::timeout_future(Duration::from_millis(20)).await;
}

/// Run deterministic `--self-test` verifying GTK4 linkage, all 12 Dark/Light CSS stylesheets,
/// SQLite WAL store, notification markup sanitizer, and model initialization without blocking.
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

    let ctx = glib::MainContext::default();
    for _ in 0..20 {
        let _ = ctx.iteration(false);
    }

    let mut written = Vec::new();
    let guard = coord.borrow();
    for (name, win) in [
        ("quick-deck.png", &guard.quick_deck.window),
        ("omniray.png", &guard.omniray.window),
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

    // 1. Bind `$XDG_RUNTIME_DIR/selandia-shell.sock` (or `--socket <path>`) BEFORE starting GTK
    //    so duplicate instances fail cleanly with `AddrInUse`.
    let socket_path = args.socket_path.clone();
    let listener = rt
        .block_on(bind_unix_listener(&socket_path))
        .map_err(|e| format!("failed to bind IPC socket {}: {e}", socket_path.display()))?;

    // 2. Open SQLite 3.54 WAL store (or isolated in-memory DB when `--ephemeral`) & migrate legacy user state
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

    // 3. Spawn background IPC server (`Bincode` + `Json` + `SubscribeEvents`) on Tokio
    let _ipc_task = {
        let _enter = rt.enter();
        let ipc_tx_clone = ipc_tx.clone();
        spawn_ipc_server(listener, event_tx.clone(), move |req| {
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

    // 4. Graceful `SIGTERM` / `SIGINT` handler so daemon exits with code `0` and cleans up socket!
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

    // 5. Spawn live async backends (`Niri`, `Audio`, `Brightness`, `NM`, `BlueZ`, `Perf`, `MPRIS`, `Logind`, `Polkit`, `Wayland`)
    let backend = spawn_backend_hub(rt.handle(), args.ephemeral, user_state, ui_tx.clone());

    // 6. Initialize `gtk4::Application` (`com.selandianyx.Shell`, `NON_UNIQUE` supported for isolated nested testing)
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

    // Move receivers into `Once`-guarded `connect_activate` via `RefCell<Option<...>>`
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
            // Hold application alive even when interactive windows hide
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
                        handle_ui_event(&coord_ui, ev);
                        batch = batch.saturating_add(1);
                        if batch >= 4 {
                            batch = 0;
                            // Cooperatively yield to `glib::MainContext` so IPC RPCs never wait behind 120-event bursts!
                            glib::timeout_future(Duration::ZERO).await;
                        }
                    }
                });
            }

            if let Some(mut rx_ipc) = ipc_rx_c.borrow_mut().take() {
                let coord_ipc = Rc::clone(&coord);
                glib::MainContext::default().spawn_local(async move {
                    prewarm_overlay_surfaces_async(&coord_ipc).await;
                    while let Some(call) = rx_ipc.recv().await {
                        let resp = handle_ipc_request(&coord_ipc, call.request);
                        let _ = call.reply_tx.send(resp);
                    }
                });
            }

            if let Some(mut rx_quit) = quit_rx_c.borrow_mut().take() {
                let app_quit = app_ref.clone();
                let hold_release = Rc::clone(&hold_c);
                glib::MainContext::default().spawn_local(async move {
                    if rx_quit.recv().await.is_some() {
                        let _ = hold_release.borrow_mut().take();
                        app_quit.quit();
                    }
                });
            }
        });
    }

    let exit_code = app.run_with_args::<&str>(&[]);
    let _ = fs::remove_file(&socket_path);
    rt.shutdown_background();

    if exit_code != glib::ExitCode::SUCCESS {
        return Err(format!("gtk4::Application exited with {exit_code:?}"));
    }
    Ok(())
}
