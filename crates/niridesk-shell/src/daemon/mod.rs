//! Modular single-process GTK4 (`org.niridesk.Shell`) + Tokio daemon coordinator facade.
//!
//! Cohesive sibling submodules under `crates/niridesk-shell/src/daemon/`:
//! - `bootstrap`: `ShellCoordinator::build`, CSS provider pre-warming, and `Drop` timer teardown.
//! - `startup_wiring`: Post-build subscriptions, 15s clock/calendar tick, boot sync, hotplug hook.
//! - `introspection`: Error draining, open-state predicates, widget counts, and `MonkeyProbeReport`.
//! - `surfaces_lifecycle`: Layer-shell presentation/retirement, `KeyboardMode`, masks, blur, flush.
//! - `reclaim_budget`: Coalesced `LOW`-priority `malloc_trim(0)` and staggered island reclaim delays.
//! - `theme_engine`: Bounded LRU CSS cache, live theme/locale hot-swaps, and two-phase CSS cascade.
//! - `domain_pipelines`: Clipboard WAL, notification rules, wallpaper transitions, capture, and AI.
//! - `ui_events`: GTK4 main-loop `UiEvent` dispatcher and backend/Niri snapshot synchronization.
//! - `ipc_dispatch`: Unix socket `DaemonRequest` -> `DaemonResponse` RPC and `MonkeyProbe` runner.
//! - `runtime`: EGL/GSK prewarm, `--self-test`, `--render-showcase`, and `run_shell_daemon`.
//!
//! ## Concurrency & Lock Invariants
//! - `ShellCoordinator` lives strictly inside `Rc<RefCell<Self>>` on the GTK4 main thread; Tokio
//!   worker threads never touch GTK widgets and communicate only over unbounded `mpsc` channels.
//! - Mutating methods called from GLib idle/timeout callbacks must drop `RefCell` borrows before
//!   re-entering `ShellCoordinator` or scheduling sibling main-loop callbacks.

mod bootstrap;
mod domain_pipelines;
mod gtk_log_guard;
mod introspection;
mod ipc_dispatch;
mod passkey_events;
mod reclaim_budget;
mod runtime;
mod stage_rail_bridge;
mod startup_wiring;
mod surfaces_lifecycle;
mod theme_engine;
mod ui_events;

pub(in crate::daemon) use bootstrap::push_css_error;
pub(crate) use reclaim_budget::{
    cancel_and_flush_allocator_trim, cancel_pending_allocator_trim, island_reclaim_delay_ms,
    schedule_coalesced_allocator_trim, trim_allocator_memory,
};
pub(crate) use stage_rail_bridge::match_desktop_app_for_stage;
pub(in crate::daemon) use startup_wiring::remove_source_if_live;
pub use runtime::{run_render_showcase, run_self_test, run_shell_daemon};
pub use theme_engine::{CssCacheKey, ThemeUpdateParams};

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::rc::Rc;
use std::time::Instant;

use gtk4_layer_shell::KeyboardMode;
use niridesk_design::{ColorFieldDamper, StageUiResidencePolicy};
use niridesk_ipc::DaemonEvent;
use tokio::sync::{broadcast, mpsc};

use crate::backend::BackendHandle;
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::ai_drawer::AiDrawerSurface;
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
    pub(in crate::daemon) scenes: ipc_dispatch::SceneHub,
    pub(in crate::daemon) preferences: theme_engine::preferences::Queue,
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
    pub kb_flush_timer: Option<glib::SourceId>,
    pub last_kb_flush: Option<Instant>,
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
    /// Periodic 15s clock refresh and due SQLite `calendar_reminders` notification timer.
    pub startup_clock_timer: Option<glib::SourceId>,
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
