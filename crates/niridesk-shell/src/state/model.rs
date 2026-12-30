//! Core mutable GTK4 main-thread desktop state container (`ShellModel`).
//!
//! - **What this file owns**: `ShellModel` struct definition, initialization from
//!   `UserDesktopState` + `StateStore` (with ephemeral isolation), uptime/locale accessors,
//!   notification rule reloading, and performance OSD payload formatting.
//! - **Explicitly does NOT touch**: Owned exclusively on the GTK4 main thread inside
//!   `ShellCoordinator`; never accessed from Tokio worker threads.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

use niridesk_design::ResolvedTheme;
use niridesk_ipc::{OsdPayload, ShellStateSnapshot, UiLocale};
use niridesk_sys::{
    AiWorkspaceConfig, AudioSnapshot, BluetoothSnapshot, DesktopAppEntry, LanguageConfigFile,
    MprisTrackInfo, NetworkStatus, NiriLiveState, NotificationRuleEngine, SniItemSnapshot,
    StateStore, SystemTelemetrySnapshot, UserDesktopState, WallpaperDisplayPrefs,
    WallpaperStateFile, WifiAccessPoint, WirelessBatterySnapshot, load_and_migrate_ai_workspace,
    state_root_dir,
};

use super::storage::ShellStore;
use super::theme_catalog::{discover_wallpaper_catalog, resolve_initial_theme};
use super::time_calendar::set_clock_timezone_override;

/// Core mutable state owned exclusively on the GTK4 main thread.
pub struct ShellModel {
    pub started_at: Instant,
    pub ephemeral: bool,
    pub user_state: UserDesktopState,
    pub(crate) store: ShellStore,
    pub theme: ResolvedTheme,
    pub snapshot: ShellStateSnapshot,
    /// True only while a game request owns an actual false-to-true
    /// transition. A user's toggle gives up that ownership immediately.
    pub(crate) perf_dnd_owned: bool,
    pub(crate) perf_dnd_requested: bool,
    pub night_light_enabled: bool,
    pub night_light_kelvin: u32,
    pub wallpaper_catalog: Vec<PathBuf>,
    pub wallpaper_idx: usize,
    pub wallpaper_display: WallpaperDisplayPrefs,
    pub desktop_apps: Vec<DesktopAppEntry>,
    pub desktop_apps_gen: u64,
    pub niri: NiriLiveState,
    pub(crate) paste: super::paste::PasteSession,
    /// Serialize verified compositor changes without queuing stale targets.
    pub(crate) cast_pending: bool,
    pub audio: AudioSnapshot,
    pub network_status: Option<NetworkStatus>,
    pub wifi_aps: Vec<WifiAccessPoint>,
    pub wifi_scanning: bool,
    pub wifi_cache: super::WifiCache,
    pub wifi_scan_failed: bool,
    pub brightness_available: bool,
    pub brightness_live: niridesk_sys::BrightnessFeedback,
    pub bluetooth: BluetoothSnapshot,
    pub wireless_batteries: WirelessBatterySnapshot,
    pub mpris: Option<MprisTrackInfo>,
    pub mpris_synced_at: Option<Instant>,
    pub telemetry: Option<SystemTelemetrySnapshot>,
    pub tray_items: Vec<SniItemSnapshot>,
    pub(super) stage_tray: super::stage_tray::StageTrayRoutes,
    pub ai_workspace: AiWorkspaceConfig,
    pub notif_rules: NotificationRuleEngine,
    pub rail_layout: niridesk_sys::RailLayoutConfig,
    // A failed or superseded load must not silence the existing probes.
    pub rail_layout_requested: u64,
    pub rail_layout_applied: u64,
    pub evaluated_rail_capsules: Vec<niridesk_sys::EvaluatedRailCapsule>,
    pub recording_elapsed_ms: u64,
    pub next_notif_external_id: u32,
    pub sync_tag_to_ext_id: HashMap<String, u32>,
    pub ext_id_to_db_id: HashMap<u32, i64>,
    pub active_dbus_ext_ids: HashMap<u32, crate::notifications_dbus::NotificationLease>,
    pub omni_data_gen: u64,
    pub gtk_warnings: Vec<String>,
    pub last_dispatch_latency_us: u64,
}

impl ShellModel {
    /// Derive a candidate from the last published backdrop, never from an
    /// unconfirmed request. No filesystem access or speculative cursor advance.
    pub(crate) fn next_wallpaper_choice(&self) -> super::WallpaperChoice {
        let files = &self.wallpaper_catalog;
        let current = self.snapshot.wallpaper_path.as_deref()
            .and_then(|path| files.iter().position(|p| p == std::path::Path::new(path)))
            .unwrap_or(self.wallpaper_idx);
        let catalog = (!files.is_empty())
            .then(|| files[(current + 1) % files.len()].to_str().map(String::from))
            .flatten();
        super::WallpaperChoice::Next { catalog }
    }

    pub fn new(ephemeral: bool, store: StateStore, user_state: UserDesktopState) -> Self {
        Self::prepare(ephemeral, &store, user_state)
    }

    pub(crate) fn prepare(ephemeral: bool, store: &StateStore, user_state: UserDesktopState) -> Self {
        let theme = resolve_initial_theme(&user_state);
        let wallpaper_catalog = discover_wallpaper_catalog(&user_state);
        let initial_wp = user_state
            .wallpaper
            .resolved_static_backdrop()
            .or_else(|| wallpaper_catalog.first().cloned());
        let wallpaper_idx = initial_wp
            .as_ref()
            .and_then(|p| wallpaper_catalog.iter().position(|c| c == p))
            .unwrap_or(0);

        let projections = ShellStore::hydrate(store);
        let unread = projections.unread_notification_count();
        let dark_mode = theme.mode.is_dark();
        let preset_id = theme.preset_id.clone();
        let locale = UiLocale::from_code(&user_state.language.ui_language);

        let (ai_workspace, notif_rules, rail_layout) = if ephemeral {
            (
                AiWorkspaceConfig::default(),
                ShellStore::load_rules(store, true),
                niridesk_sys::RailLayoutConfig::default(),
            )
        } else {
            let state_dir = state_root_dir();
            let ai_cfg = load_and_migrate_ai_workspace(&state_dir, store)
                .map(|(cfg, _)| cfg)
                .unwrap_or_else(|_| AiWorkspaceConfig {
                    profiles: Vec::new(),
                    active_profile: String::new(),
                    ..Default::default()
                });
            let rules = ShellStore::load_rules(store, false);
            let rail_cfg =
                niridesk_sys::RailLayoutConfig::load_from(&niridesk_sys::default_rail_layout_path());
            (ai_cfg, rules, rail_cfg)
        };

        let wallpaper_display = if ephemeral {
            WallpaperDisplayPrefs::default()
        } else {
            let wp_state = WallpaperStateFile::load_default();
            let sel_key = wp_state.selection.as_ref().map(|s| s.path.as_str());
            wp_state.effective_display_for(sel_key)
        };

        let (clock_sync_system_tz, clock_timezone) = if ephemeral {
            set_clock_timezone_override(None);
            (true, None)
        } else {
            let lang_cfg = LanguageConfigFile::load_from(&LanguageConfigFile::default_path());
            let eff_tz = lang_cfg.effective_clock_timezone().map(str::to_string);
            let sync = eff_tz.is_none();
            set_clock_timezone_override(eff_tz.clone());
            (sync, eff_tz)
        };

        let snapshot = ShellStateSnapshot {
            daemon_pid: std::process::id(),
            uptime_ms: 0,
            rail_visible: true,
            rail_edge: user_state.appearance.rail_edge,
            open_surfaces: Vec::new(),
            active_workspace_id: Some(1),
            focused_app_id: None,
            focused_title: None,
            perf_mode: user_state.performance.resolved_perf_mode(),
            perf_auto: user_state.performance.auto_dynamic,
            idle_inhibited: false,
            dnd_enabled: false,
            unread_notifications: unread,
            audio_volume_percent: 65,
            audio_muted: false,
            mic_muted: false,
            brightness_percent: if ephemeral { 100 } else { u8::MAX },
            active_theme_preset: preset_id,
            dark_mode,
            wallpaper_path: initial_wp.map(|p| p.display().to_string()),
            locale,
            recording_active: false,
            tray_item_count: 0,
            running_window_count: 0,
            clock_sync_system_tz,
            clock_timezone,
            rail_style: user_state.appearance.rail_style,
            rail_show_telemetry: user_state.appearance.rail_show_telemetry,
            active_cast_count: 0,
            active_cast_dynamic: false,
            active_cast_summary: None,
            overview_open: false,
        };

        let initial_audio = AudioSnapshot {
            overamp_enabled: user_state.appearance.audio_overamp,
            ..AudioSnapshot::default()
        };

        Self {
            started_at: Instant::now(),
            ephemeral,
            night_light_enabled: user_state.night_light.enabled,
            night_light_kelvin: u32::from(user_state.night_light.kelvin.clamp(2500, 6500)),
            store: projections,
            theme,
            snapshot,
            perf_dnd_owned: false,
            // Loading a saved game preference must not silently change DND on login.
            perf_dnd_requested: user_state.performance.resolved_perf_mode() == niridesk_ipc::PerfMode::Gaming
                && user_state.performance.gaming_auto_dnd,
            user_state,
            wallpaper_catalog,
            wallpaper_idx,
            wallpaper_display,
            desktop_apps: Vec::new(),
            desktop_apps_gen: 0,
            niri: NiriLiveState::default(),
            paste: super::paste::PasteSession::default(),
            cast_pending: false,
            audio: initial_audio,
            network_status: None,
            wifi_aps: Vec::new(),
            wifi_scanning: false,
            wifi_cache: Default::default(),
            wifi_scan_failed: false,
            brightness_available: ephemeral,
            brightness_live: Default::default(),
            bluetooth: BluetoothSnapshot::default(),
            wireless_batteries: WirelessBatterySnapshot::default(),
            mpris: None,
            mpris_synced_at: None,
            telemetry: None,
            tray_items: Vec::new(),
            stage_tray: Default::default(),
            ai_workspace,
            notif_rules,
            rail_layout,
            rail_layout_requested: 0,
            rail_layout_applied: 0,
            evaluated_rail_capsules: Vec::new(),
            recording_elapsed_ms: 0,
            next_notif_external_id: 1,
            sync_tag_to_ext_id: HashMap::new(),
            ext_id_to_db_id: HashMap::new(),
            active_dbus_ext_ids: HashMap::new(),
            omni_data_gen: 1,
            gtk_warnings: Vec::new(),
            last_dispatch_latency_us: 0,
        }
    }

    pub fn refresh_uptime(&mut self) {
        self.snapshot.uptime_ms =
            u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
    }

    #[inline]
    pub fn locale(&self) -> UiLocale {
        self.snapshot.locale
    }

    /// Return `true` when localized UI is Chinese (`zh_CN` default).
    #[inline]
    pub fn is_zh(&self) -> bool {
        self.snapshot.locale.is_zh()
    }

    pub fn reload_notification_rules(&self) {
        let _ = self.request_rules(true);
    }

    pub(crate) fn request_rules(&self, explicit: bool) -> bool {
        let Some(token) = self.store.rules.start(explicit) else {
            return true;
        };
        let ephemeral = self.ephemeral;
        // SQLite accepts up to 512 serialized rules of 64 KiB each. Reserve
        // one maximum batch until GTK receives this single pending result.
        let accepted = self.store.port.submit(512 * 64 * 1024, move |worker| {
                let legacy = (!ephemeral).then(NotificationRuleEngine::default_json_path);
                NotificationRuleEngine::try_load(Some(&worker.db), legacy.as_deref())
            },
            move |coord, rules| {
                let mut guard = coord.borrow_mut();
                if guard.model.store.rules.finish(token) && guard.model.ephemeral == ephemeral {
                    if let Ok(rules) = rules {
                        guard.model.notif_rules = rules;
                        guard.model.store.rules.reply(true);
                    } else if guard.model.store.rules.reply(false) {
                        // Periodic refreshes never flood the desktop with
                        // warnings. An explicit user edit needs visible status.
                        guard.storage_warning(
                            "通知规则读取失败，已保留当前规则。",
                            "Could not reload notification rules. Previous rules remain active.",
                        );
                    }
                } else if !guard.model.request_rules(true) {
                    guard.storage_busy();
                }
            });
        if !accepted {
            self.store.rules.finish(token);
            self.store.rules.reply(false);
        }
        accepted
    }

    pub fn format_osds_for_perf(&self) -> OsdPayload {
        OsdPayload::PerformanceMode {
            mode: self.snapshot.perf_mode,
            auto_enabled: self.snapshot.perf_auto,
        }
    }
}
