//! Live GTK4 `CssProvider` cache, atomic theme/settings hot-swap engine, user theme config
//! persistence, and deferred 16ms display CSS cascade + glibc allocator housekeeping.
//!
//! ## What This Module Owns
//! - [`ThemeUpdateParams`] and [`CssCacheKey`] differentiating every CSS-affecting property
//!   (`preset_id`, `dark`, `eye_care`, `corner_profile`, `reduced_motion`, `opacity`, `font_scale`).
//! - [`ShellCoordinator::apply_theme_live`] & [`ShellCoordinator::apply_theme_and_settings_live`],
//!   including bounded LRU cache eviction (`MAX_DYNAMIC_CSS_CACHE_ENTRIES`), Layer-Shell edge reflow,
//!   `appearance.json` / `language.json` persistence, and `BackendCommand::WriteCrossAppTheme`.
//! - 16ms deferred housekeeping (`schedule_deferred_theme_housekeeping`,
//!   `flush_deferred_theme_housekeeping`, `trim_allocator_memory`).
//!
//! ## What This Module Does NOT Own
//! - Initial boot pre-warming of all preset providers (`ShellCoordinator::build` in `mod.rs`).
//! - Surface unmap state machines (`surfaces_lifecycle`) or RPC decoding (`ipc_dispatch`).
//!
//! ## Concurrency & Safety Invariants
//! - Cache eviction never drops either the currently active key or the incoming key.
//! - Pure theme/preset bursts (`in_theme_burst`) defer the display-wide `GtkCssProvider` swap onto
//!   a 16ms VSync coalescing timer so multi-preset sweeps never stall synchronous IPC calls, while
//!   `edge_changed` / `locale_changed` updates flush immediately.
//! - When `model.ephemeral` is `true`, host `~/.config/niridesk/` files are never touched.

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::Path;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gtk4::prelude::WidgetExt;
use niridesk_design::{
    ColorMode, CornerProfile, DayNightSchedule, DynamicThemeRequest, DynamicVariant, EyeCareMode,
    Rgb, default_preset, default_schedule_path, evaluate_schedule, find_preset,
    generate_shell_gtk4_css, load_day_night_schedule, parse_dynamic_preset_id,
    resolve_opacity_override, tr, utc_minute_and_doy_from_unix,
};
use niridesk_ipc::{DaemonEvent, DockEdge, OsdPayload, RailStyle, UiLocale};
use niridesk_sys::{AppearanceConfigFile, LanguageConfigFile, load_user_desktop_state};

use super::ShellCoordinator;
use super::reclaim_budget::{
    cancel_and_flush_allocator_trim, schedule_coalesced_allocator_trim, trim_allocator_memory,
};
use crate::state::{BackendCommand, set_clock_timezone_override};

/// Full theme & desktop customization parameters accepted by `ReloadTheme` / `SetDockEdge` / `SetLocale`.
#[derive(Debug, Clone, Default)]
pub struct ThemeUpdateParams {
    pub preset: Option<String>,
    pub dark: Option<bool>,
    pub eye_care: Option<String>,
    pub corner_profile: Option<String>,
    pub rail_edge: Option<DockEdge>,
    pub rail_style: Option<RailStyle>,
    pub rail_show_telemetry: Option<bool>,
    pub locale: Option<UiLocale>,
    pub opacity_override: Option<f32>,
    pub font_scale: Option<f32>,
    pub reduced_motion: Option<bool>,
    pub clear_opacity_override: bool,
    pub dynamic_palette: Option<bool>,
    pub wallpaper_seed: Option<String>,
    pub dynamic_variant: Option<String>,
    pub optical_frost_ring: Option<bool>,
    pub hue_nudge_deg: Option<f32>,
    pub chroma_scale: Option<f32>,
}

impl ThemeUpdateParams {
    /// Return `true` when every explicit override field is unset (i.e. `Super+Ctrl+R` /
    /// `niridesk-ctl reload` / Omni-Ray full desktop hot-reload).
    pub const fn is_explicit_empty_reload(&self) -> bool {
        self.preset.is_none()
            && self.dark.is_none()
            && self.eye_care.is_none()
            && self.corner_profile.is_none()
            && self.rail_edge.is_none()
            && self.rail_style.is_none()
            && self.rail_show_telemetry.is_none()
            && self.locale.is_none()
            && self.opacity_override.is_none()
            && self.font_scale.is_none()
            && self.reduced_motion.is_none()
            && !self.clear_opacity_override
            && self.dynamic_palette.is_none()
            && self.wallpaper_seed.is_none()
            && self.dynamic_variant.is_none()
            && self.optical_frost_ring.is_none()
            && self.hue_nudge_deg.is_none()
            && self.chroma_scale.is_none()
    }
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
    pub optical_frost_ring: bool,
    pub ui_sans_family: String,
    pub cjk_fallback_family: String,
    pub display_family: String,
    pub mono_family: String,
    pub roles_hash: u64,
}

impl CssCacheKey {
    pub fn from_theme(theme: &niridesk_design::ResolvedTheme) -> Self {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        theme.roles.background.to_hex().hash(&mut h);
        theme.roles.surface_card.to_hex().hash(&mut h);
        theme.roles.accent.to_hex().hash(&mut h);
        theme.roles.secondary.to_hex().hash(&mut h);
        theme.roles.hairline.to_hex().hash(&mut h);
        theme.roles.ink.to_hex().hash(&mut h);
        Self {
            preset_id: theme.preset_id.clone(),
            dark: theme.mode.is_dark(),
            eye_care: theme.eye_care,
            corner_profile: theme.corner_profile,
            reduced_motion: theme.reduced_motion,
            opacity_bits: theme.opacity_override.map_or(0, f32::to_bits),
            font_scale_bits: (theme.font_scale * 1000.0).round() as u32,
            optical_frost_ring: theme.optical_frost_ring,
            ui_sans_family: theme.ui_sans_family.clone(),
            cjk_fallback_family: theme.cjk_fallback_family.clone(),
            display_family: theme.display_family.clone(),
            mono_family: theme.mono_family.clone(),
            roles_hash: h.finish(),
        }
    }
}

pub(super) const MAX_DYNAMIC_CSS_CACHE_ENTRIES: usize = 2;

/// Fault-isolated state machine evaluating [`DayNightSchedule`] on local clock ticks with a
/// manual-override latch that suppresses fighting the user until the next sunrise/sunset or
/// clock boundary flips the scheduled polarity.
#[derive(Debug, Clone, Default)]
pub(crate) struct DayNightSchedulerState {
    schedule: DayNightSchedule,
    last_auto_target: Option<ColorMode>,
    /// When `Some(window_mode)`, the user manually overrode polarity while inside a scheduled
    /// window whose target was `window_mode`. Auto-clears as soon as `evaluate_schedule` reports
    /// a different target mode (crossing the next sunrise/sunset or fixed-clock boundary).
    override_latched_window: Option<ColorMode>,
    last_file_mtime: Option<SystemTime>,
    file_seen: bool,
}

impl DayNightSchedulerState {
    /// Whether an active (non-`Off`) schedule requires a periodic local-clock timer.
    pub(crate) const fn is_active(&self) -> bool {
        !matches!(self.schedule, DayNightSchedule::Off)
    }

    #[cfg(test)]
    pub(crate) const fn schedule(&self) -> DayNightSchedule {
        self.schedule
    }

    #[cfg(test)]
    pub(crate) const fn override_latched_window(&self) -> Option<ColorMode> {
        self.override_latched_window
    }

    /// Replace the active schedule. Any change clears the previous manual-override latch so the
    /// newly saved schedule takes effect deterministically.
    pub(crate) fn set_schedule(&mut self, next: DayNightSchedule) {
        if next != self.schedule {
            self.schedule = next;
            self.last_auto_target = None;
            self.override_latched_window = None;
        }
    }

    /// Check `path` metadata and reload only when the file's mtime changes (or when the file
    /// appears/disappears). Missing, symlinked, oversized, or corrupt files safely degrade to `Off`.
    pub(crate) fn sync_from_disk(&mut self, path: &Path) -> bool {
        let meta = fs::symlink_metadata(path).ok();
        let Some(m) = meta else {
            let changed = self.file_seen || self.is_active();
            self.file_seen = false;
            self.last_file_mtime = None;
            self.set_schedule(DayNightSchedule::Off);
            return changed;
        };
        if !m.file_type().is_file() {
            let changed = self.is_active();
            self.last_file_mtime = None;
            self.set_schedule(DayNightSchedule::Off);
            return changed;
        }
        let mtime = m.modified().ok();
        if self.file_seen && mtime.is_some() && mtime == self.last_file_mtime {
            return false;
        }
        self.file_seen = true;
        self.last_file_mtime = mtime;
        let next = load_day_night_schedule(path);
        let changed = next != self.schedule;
        self.set_schedule(next);
        changed
    }

    /// Evaluate the schedule at `(minute_of_day, day_of_year)` against `current_dark`.
    /// Returns `Some(target_dark)` only when an automatic polarity transition should be applied.
    pub(crate) fn evaluate(
        &mut self,
        minute_of_day: u16,
        day_of_year: u16,
        current_dark: bool,
    ) -> Option<bool> {
        let ev = evaluate_schedule(&self.schedule, minute_of_day, day_of_year);
        let Some(target) = ev.target_mode else {
            self.last_auto_target = None;
            self.override_latched_window = None;
            return None;
        };

        if let Some(latched_window) = self.override_latched_window {
            if target == latched_window {
                // Still inside the window the user manually overrode — never fight them.
                return None;
            }
            // Boundary crossed (sunrise/sunset or fixed clock edge): auto-clear the latch.
            self.override_latched_window = None;
        }

        self.last_auto_target = Some(target);
        let target_dark = target.is_dark();
        (target_dark != current_dark).then_some(target_dark)
    }

    /// Record a user-initiated Dark/Light switch so the scheduler latches the current scheduled
    /// window when the user diverges from it, or clears the latch if they switch back in line.
    pub(crate) fn record_manual_polarity_change(
        &mut self,
        minute_of_day: u16,
        day_of_year: u16,
        new_dark: bool,
    ) {
        let Some(target) = evaluate_schedule(&self.schedule, minute_of_day, day_of_year).target_mode
        else {
            self.override_latched_window = None;
            return;
        };
        if target.is_dark() != new_dark {
            self.override_latched_window = Some(target);
        } else {
            self.override_latched_window = None;
        }
    }
}

/// Zero-subprocess local `(minute_of_day, day_of_year)` via GLib with pure-Rust UTC fallback.
pub(crate) fn current_local_minute_and_doy() -> (u16, u16) {
    if let Ok(dt) = glib::DateTime::now_local() {
        let minute = (dt.hour().clamp(0, 23) as u16) * 60 + (dt.minute().clamp(0, 59) as u16);
        let doy = (dt.day_of_year().clamp(1, 366)) as u16;
        return (minute, doy);
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    utc_minute_and_doy_from_unix(secs)
}

struct SolarSchedulerSlot {
    state: DayNightSchedulerState,
    timer: Option<glib::SourceId>,
    coord: Weak<RefCell<ShellCoordinator>>,
    ephemeral: bool,
}

thread_local! {
    static SOLAR_SCHEDULER: RefCell<Option<SolarSchedulerSlot>> = const { RefCell::new(None) };
    static APPLYING_SOLAR_TICK: Cell<bool> = const { Cell::new(false) };
}

fn arm_or_cancel_solar_timer_locked(slot: &mut SolarSchedulerSlot) {
    if slot.ephemeral || !slot.state.is_active() {
        if let Some(src) = slot.timer.take() {
            src.remove();
        }
        return;
    }
    if slot.timer.is_some() {
        return;
    }
    let src = glib::timeout_add_local(Duration::from_secs(60), move || {
        run_day_night_scheduler_tick()
    });
    slot.timer = Some(src);
}

fn apply_solar_target_dark(weak_coord: &Weak<RefCell<ShellCoordinator>>, target_dark: bool) {
    let Some(strong) = weak_coord.upgrade() else {
        return;
    };
    APPLYING_SOLAR_TICK.with(|flag| flag.set(true));
    let _ = strong.borrow_mut().apply_theme_live(None, Some(target_dark));
    APPLYING_SOLAR_TICK.with(|flag| flag.set(false));
}

fn run_day_night_scheduler_tick() -> glib::ControlFlow {
    let (weak_coord, target_dark, keep_running) = SOLAR_SCHEDULER.with(|cell| {
        let mut opt = cell.borrow_mut();
        let Some(slot) = opt.as_mut() else {
            return (None, None, false);
        };
        if slot.ephemeral || slot.coord.strong_count() == 0 {
            if let Some(src) = slot.timer.take() {
                src.remove();
            }
            return (None, None, false);
        }
        if let Some(path) = default_schedule_path() {
            slot.state.sync_from_disk(&path);
        }
        if !slot.state.is_active() {
            // Immediately drop the 60s timer when schedule flips to `Off` (zero idle CPU).
            slot.timer = None;
            return (None, None, false);
        }
        let current_dark = slot
            .coord
            .upgrade()
            .is_some_and(|c| c.borrow().model.snapshot.dark_mode);
        let (now_min, now_doy) = current_local_minute_and_doy();
        let next = slot.state.evaluate(now_min, now_doy, current_dark);
        (Some(slot.coord.clone()), next, true)
    });

    if let (Some(weak), Some(dark)) = (weak_coord, target_dark) {
        apply_solar_target_dark(&weak, dark);
    }
    if keep_running {
        glib::ControlFlow::Continue
    } else {
        glib::ControlFlow::Break
    }
}

/// Install the live local Day/Night polarity scheduler for `rc_coord`.
/// Skipped completely when `ephemeral` is `true` or when `day-night-schedule.json` is `Off`
/// (zero background timers when disabled).
pub(crate) fn install_day_night_scheduler(rc_coord: &Rc<RefCell<ShellCoordinator>>) {
    let ephemeral = rc_coord.borrow().model.ephemeral;
    if ephemeral {
        return;
    }
    let current_dark = rc_coord.borrow().model.snapshot.dark_mode;
    let initial_target = SOLAR_SCHEDULER.with(|cell| {
        let mut slot = SolarSchedulerSlot {
            state: DayNightSchedulerState::default(),
            timer: None,
            coord: Rc::downgrade(rc_coord),
            ephemeral,
        };
        if let Some(path) = default_schedule_path() {
            slot.state.sync_from_disk(&path);
        }
        let target = if slot.state.is_active() {
            let (now_min, now_doy) = current_local_minute_and_doy();
            slot.state.evaluate(now_min, now_doy, current_dark)
        } else {
            None
        };
        arm_or_cancel_solar_timer_locked(&mut slot);
        if let Some(mut prev) = cell.borrow_mut().replace(slot)
            && let Some(src) = prev.timer.take()
        {
            src.remove();
        }
        target
    });
    if let Some(dark) = initial_target {
        apply_solar_target_dark(&Rc::downgrade(rc_coord), dark);
    }
}

fn sync_day_night_scheduler_from_disk_deferred(current_dark: bool) {
    let (weak_opt, pending_dark) = SOLAR_SCHEDULER.with(|cell| {
        let mut opt = cell.borrow_mut();
        let Some(slot) = opt.as_mut() else {
            return (None, None);
        };
        if slot.ephemeral {
            return (None, None);
        }
        if let Some(path) = default_schedule_path() {
            slot.state.sync_from_disk(&path);
        }
        arm_or_cancel_solar_timer_locked(slot);
        let next = if slot.state.is_active() {
            let (now_min, now_doy) = current_local_minute_and_doy();
            slot.state.evaluate(now_min, now_doy, current_dark)
        } else {
            None
        };
        (Some(slot.coord.clone()), next)
    });

    if let (Some(weak), Some(dark)) = (weak_opt, pending_dark) {
        // Defer applying because we may currently be inside `apply_theme_and_settings_live`.
        glib::idle_add_local_once(move || {
            apply_solar_target_dark(&weak, dark);
        });
    }
}

fn notify_manual_polarity_change(new_dark: bool) {
    if APPLYING_SOLAR_TICK.with(Cell::get) {
        return;
    }
    SOLAR_SCHEDULER.with(|cell| {
        if let Some(slot) = cell.borrow_mut().as_mut()
            && !slot.ephemeral
            && slot.state.is_active()
        {
            let (now_min, now_doy) = current_local_minute_and_doy();
            slot.state
                .record_manual_polarity_change(now_min, now_doy, new_dark);
        }
    });
}

/// Sync persisted font families, mono size, and icon theme from disk `appearance.json` into the
/// in-memory `user_state.appearance` snapshot so subsequent incremental theme/edge toggles never
/// revert fonts hydrated by `Super+Ctrl+R`.
fn sync_appearance_fonts_from_disk(
    appearance: &mut niridesk_sys::apps_and_store::state_store::MigratedAppearanceState,
    app_cfg: &AppearanceConfigFile,
) {
    appearance.font = app_cfg.font.clone();
    appearance.mono_font = app_cfg.mono_font.clone();
    appearance.mono_size = app_cfg.mono_size;
    appearance.icon_theme = app_cfg.icon_theme.clone();
}

/// Extract explicit non-default font overrides from `user_state.appearance`.
fn resolve_font_overrides_from_appearance(
    appearance: &niridesk_sys::apps_and_store::state_store::MigratedAppearanceState,
) -> (Option<&str>, Option<&str>, Option<f32>) {
    let saved_ui = appearance.font.trim();
    let ui_override = (!saved_ui.is_empty() && saved_ui != "Noto Sans CJK SC").then_some(saved_ui);
    let saved_mono = appearance.mono_font.trim();
    let mono_override = (!saved_mono.is_empty() && saved_mono != "JetBrainsMono Nerd Font")
        .then_some(saved_mono);
    let mono_sz = appearance.mono_size;
    let mono_size_override = ((mono_sz - 11.5).abs() > 0.05).then_some(mono_sz as f32);
    (ui_override, mono_override, mono_size_override)
}

impl ShellCoordinator {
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

    /// Apply live theme, `CornerProfile`, `EyeCareMode`, `DockEdge`, `RailStyle`, `UiLocale`,
    /// `opacity_override`, `font_scale`, and `reduced_motion` updates atomically across GTK4 CSS,
    /// Layer-Shell anchors, and state files.
    ///
    /// When `params.is_explicit_empty_reload()` is `true` (triggered by `Super+Ctrl+R` /
    /// `niridesk-ctl reload` / Omni-Ray "Reload Theme"), performs a **full desktop hot-reload**:
    /// re-reads `appearance.json`, `language.json`, `night-light.json`, and notification rules
    /// from disk, forces fresh GTK4 CSS provider recompilation + display cascade, refreshes all
    /// surfaces & compositor blur, re-syncs cross-app themes + Niri config + wallpaper + idle
    /// timers + performance policy + `.desktop` apps, and shows Micro-OSD confirmation.
    pub fn apply_theme_and_settings_live(
        &mut self,
        params: ThemeUpdateParams,
    ) -> Result<(), String> {
        let explicit_empty_reload = params.is_explicit_empty_reload();

        // Full disk re-hydration on `Super+Ctrl+R` / `niridesk-ctl reload` (`!ephemeral`).
        let mut disk_icon_theme: Option<String> = self.model.theme.icon_theme_override.clone();
        let mut disk_ui_font: Option<String> = None;
        let mut disk_mono_font: Option<String> = None;
        let mut disk_mono_size: Option<f32> = None;

        let effective_params = if explicit_empty_reload && !self.model.ephemeral {
            let app_cfg = AppearanceConfigFile::load_from(&AppearanceConfigFile::default_path());
            let lang_cfg = LanguageConfigFile::load_from(&LanguageConfigFile::default_path());
            let disk_state = load_user_desktop_state();

            let eff_tz = lang_cfg.effective_clock_timezone().map(str::to_string);
            let sync_tz = eff_tz.is_none();
            set_clock_timezone_override(eff_tz.clone());
            self.model.snapshot.clock_sync_system_tz = sync_tz;
            self.model.snapshot.clock_timezone = eff_tz;

            self.model.night_light_enabled = disk_state.night_light.enabled;
            self.model.night_light_kelvin = u32::from(disk_state.night_light.kelvin.clamp(2500, 6500));
            self.model.user_state.night_light = disk_state.night_light;
            self.backend.send(BackendCommand::SetNightLight {
                enabled: self.model.night_light_enabled,
                kelvin: self.model.night_light_kelvin,
            });

            self.model.audio.overamp_enabled = app_cfg.audio_overamp;
            self.model.user_state.appearance.audio_overamp = app_cfg.audio_overamp;
            self.backend.send(BackendCommand::SetOveramp(app_cfg.audio_overamp));

            sync_appearance_fonts_from_disk(&mut self.model.user_state.appearance, &app_cfg);
            disk_icon_theme = app_cfg.icon_theme.clone();
            disk_ui_font = (!app_cfg.font.trim().is_empty() && app_cfg.font != "Noto Sans CJK SC")
                .then(|| app_cfg.font.clone());
            disk_mono_font = (!app_cfg.mono_font.trim().is_empty()
                && app_cfg.mono_font != "JetBrainsMono Nerd Font")
                .then(|| app_cfg.mono_font.clone());
            disk_mono_size = ((app_cfg.mono_size - 11.5).abs() > 0.05).then_some(app_cfg.mono_size as f32);

            let op_override =
                resolve_opacity_override(app_cfg.opacity as f32, app_cfg.custom_opacity);
            let disk_locale = UiLocale::try_from_code(&lang_cfg.ui_language);

            self.model.user_state.appearance.dynamic_seeds = app_cfg.dynamic_seeds.clone();
            self.model.user_state.appearance.optical_frost_ring = app_cfg.optical_frost_ring;
            self.model.user_state.appearance.hue_nudge_deg = app_cfg.hue_nudge_deg;
            self.model.user_state.appearance.chroma_scale = app_cfg.chroma_scale;
            self.model.user_state.appearance.stage_ui_residence = app_cfg.stage_ui_residence.clone();
            self.model.user_state.appearance.ui_gtk_renderer = app_cfg.ui_gtk_renderer.clone();
            self.residence_policy = niridesk_design::StageUiResidencePolicy::from_slug(
                &app_cfg.stage_ui_residence,
            )
            .unwrap_or_default();

            ThemeUpdateParams {
                preset: find_preset(&app_cfg.preset).map(|p| p.id.to_string()),
                dark: Some(!app_cfg.color_mode.eq_ignore_ascii_case("light")),
                eye_care: EyeCareMode::from_slug(&app_cfg.eye_care)
                    .map(|e| e.as_str().to_string()),
                corner_profile: app_cfg
                    .corner_profile
                    .as_deref()
                    .and_then(CornerProfile::from_slug)
                    .map(|c| c.as_str().to_string()),
                rail_edge: Some(app_cfg.rail_edge),
                rail_style: Some(app_cfg.rail_style),
                rail_show_telemetry: Some(app_cfg.rail_show_telemetry),
                locale: disk_locale,
                opacity_override: op_override,
                font_scale: (app_cfg.font_scale.is_finite()
                    && (0.85..=1.35).contains(&app_cfg.font_scale))
                    .then_some(app_cfg.font_scale),
                reduced_motion: Some(app_cfg.reduced_motion),
                clear_opacity_override: op_override.is_none(),
                dynamic_palette: Some(app_cfg.dynamic_palette_active),
                wallpaper_seed: app_cfg.wallpaper_seed.clone(),
                dynamic_variant: app_cfg.dynamic_variant.clone(),
                optical_frost_ring: app_cfg.optical_frost_ring,
                hue_nudge_deg: app_cfg.hue_nudge_deg,
                chroma_scale: app_cfg.chroma_scale,
            }
        } else {
            params
        };

        let parsed_dynamic_preset = effective_params
            .preset
            .as_deref()
            .and_then(parse_dynamic_preset_id);
        let target_dynamic = if parsed_dynamic_preset.is_some() {
            true
        } else if let Some(explicit_dyn) = effective_params.dynamic_palette {
            explicit_dyn
        } else if effective_params.preset.is_some() {
            false
        } else {
            self.model.user_state.appearance.dynamic_palette_active
        };

        let static_fallback_id = if !target_dynamic {
            effective_params
                .preset
                .as_deref()
                .unwrap_or_else(|| {
                    if find_preset(&self.model.user_state.appearance.preset).is_some() {
                        &self.model.user_state.appearance.preset
                    } else if find_preset(&self.model.snapshot.active_theme_preset).is_some() {
                        &self.model.snapshot.active_theme_preset
                    } else {
                        default_preset().id
                    }
                })
        } else if find_preset(&self.model.user_state.appearance.preset).is_some() {
            &self.model.user_state.appearance.preset
        } else {
            default_preset().id
        };
        let Some(preset) = find_preset(static_fallback_id) else {
            return Err(format!("unknown theme preset '{static_fallback_id}'"));
        };

        let target_variant = match effective_params.dynamic_variant.as_deref() {
            Some(s) if !s.trim().is_empty() => DynamicVariant::from_slug(s)
                .ok_or_else(|| format!("unknown dynamic_variant '{s}'"))?,
            _ => parsed_dynamic_preset
                .map(|(v, _)| v)
                .or_else(|| {
                    self.model
                        .user_state
                        .appearance
                        .dynamic_variant
                        .as_deref()
                        .and_then(DynamicVariant::from_slug)
                })
                .unwrap_or(DynamicVariant::TonalSpot),
        };
        let target_seed = match effective_params.wallpaper_seed.as_deref() {
            Some(s) if !s.trim().is_empty() => Rgb::from_hex(s)
                .map_err(|_| format!("invalid wallpaper_seed hex '{s}'"))?,
            _ => parsed_dynamic_preset
                .map(|(_, c)| c)
                .or_else(|| {
                    self.model
                        .user_state
                        .appearance
                        .wallpaper_seed
                        .as_deref()
                        .and_then(|s| Rgb::from_hex(s).ok())
                })
                .or_else(|| {
                    self.model
                        .user_state
                        .appearance
                        .dynamic_seeds
                        .first()
                        .and_then(|s| Rgb::from_hex(s).ok())
                })
                .unwrap_or_else(|| Rgb::hex("#39c5bb")),
        };
        let stored_optical_frost = if effective_params.optical_frost_ring.is_some() {
            effective_params.optical_frost_ring
        } else {
            self.model.user_state.appearance.optical_frost_ring
        };
        let effective_optical_frost = stored_optical_frost.unwrap_or(target_dynamic);
        let stored_hue_nudge = effective_params
            .hue_nudge_deg
            .or(self.model.user_state.appearance.hue_nudge_deg)
            .filter(|v| v.is_finite())
            .map(|v| {
                v.clamp(
                    niridesk_design::MIN_HUE_NUDGE_DEG as f32,
                    niridesk_design::MAX_HUE_NUDGE_DEG as f32,
                )
            });
        let stored_chroma_scale = effective_params
            .chroma_scale
            .or(self.model.user_state.appearance.chroma_scale)
            .filter(|v| v.is_finite())
            .map(|v| {
                v.clamp(
                    niridesk_design::MIN_CHROMA_SCALE as f32,
                    niridesk_design::MAX_CHROMA_SCALE as f32,
                )
            });

        let prev_dark = self.model.snapshot.dark_mode;
        let dark = effective_params
            .dark
            .unwrap_or(prev_dark);
        let mode = if dark {
            ColorMode::Dark
        } else {
            ColorMode::Light
        };

        let target_eye_care = match effective_params.eye_care.as_deref() {
            Some(s) if !s.trim().is_empty() => EyeCareMode::from_slug(s)
                .ok_or_else(|| format!("unknown eye_care mode '{s}'"))?,
            _ => self.model.theme.eye_care,
        };

        let explicit_corner = match effective_params.corner_profile.as_deref() {
            Some(s) if !s.trim().is_empty() => Some(
                CornerProfile::from_slug(s)
                    .ok_or_else(|| format!("unknown corner_profile '{s}'"))?,
            ),
            _ => None,
        };

        let target_reduced_motion = effective_params
            .reduced_motion
            .unwrap_or(self.model.theme.reduced_motion);

        // Switching to a different preset clears a stale opacity override unless this request
        // explicitly sets a new `opacity_override`, preserving each preset's calibrated glass tier.
        let preset_switching = !target_dynamic
            && effective_params
                .preset
                .as_deref()
                .is_some_and(|p| p != self.model.snapshot.active_theme_preset);
        let target_opacity = if effective_params.clear_opacity_override {
            None
        } else if effective_params.opacity_override.is_some() {
            effective_params.opacity_override
        } else if preset_switching {
            None
        } else {
            self.model.theme.opacity_override
        };
        let target_font_scale = effective_params
            .font_scale
            .unwrap_or(self.model.theme.font_scale);
        let target_edge = effective_params
            .rail_edge
            .unwrap_or(self.model.snapshot.rail_edge);
        let target_rail_style = effective_params
            .rail_style
            .unwrap_or(self.model.snapshot.rail_style);
        let target_rail_telemetry = effective_params
            .rail_show_telemetry
            .unwrap_or(self.model.snapshot.rail_show_telemetry);
        let target_locale = effective_params
            .locale
            .unwrap_or(self.model.snapshot.locale);

        let target_corner = if let Some(cp) = explicit_corner {
            cp
        } else if !preset_switching && !explicit_empty_reload {
            self.model.theme.corner_profile
        } else {
            preset.corner_profile
        };

        let (mut dark_theme, mut light_theme) = if target_dynamic {
            crate::state::resolve_dynamic_theme_pair_with_tuning(
                &DynamicThemeRequest {
                    seed: target_seed,
                    variant: target_variant,
                    mode,
                    eye_care: target_eye_care,
                    corner_profile: target_corner,
                    reduced_motion: target_reduced_motion,
                    opacity_override: target_opacity,
                    font_scale: Some(target_font_scale),
                    optical_frost_ring: effective_optical_frost,
                },
                stored_hue_nudge,
                stored_chroma_scale,
            )
        } else {
            let dt = preset
                .resolve_with_overrides(
                    ColorMode::Dark,
                    target_eye_care,
                    target_reduced_motion,
                    target_opacity,
                    Some(target_font_scale),
                )
                .with_corner_profile(target_corner)
                .with_optical_frost_ring(effective_optical_frost);
            let lt = preset
                .resolve_with_overrides(
                    ColorMode::Light,
                    target_eye_care,
                    target_reduced_motion,
                    target_opacity,
                    Some(target_font_scale),
                )
                .with_corner_profile(target_corner)
                .with_optical_frost_ring(effective_optical_frost);
            (dt, lt)
        };
        dark_theme = dark_theme.with_icon_theme(disk_icon_theme.clone());
        light_theme = light_theme.with_icon_theme(disk_icon_theme);
        if explicit_empty_reload {
            dark_theme = dark_theme.with_font_overrides(
                disk_ui_font.as_deref(),
                disk_mono_font.as_deref(),
                disk_mono_size,
            );
            light_theme = light_theme.with_font_overrides(
                disk_ui_font.as_deref(),
                disk_mono_font.as_deref(),
                disk_mono_size,
            );
        } else {
            let (ui_override, mono_override, mono_size_override) =
                resolve_font_overrides_from_appearance(&self.model.user_state.appearance);
            dark_theme = dark_theme.with_font_overrides(ui_override, mono_override, mono_size_override);
            light_theme = light_theme.with_font_overrides(ui_override, mono_override, mono_size_override);
        }
        let resolved = if dark {
            dark_theme.clone()
        } else {
            light_theme.clone()
        };

        let theme_changed = resolved != self.model.theme;
        let edge_changed = target_edge != self.model.snapshot.rail_edge;
        let rail_style_changed = target_rail_style != self.model.snapshot.rail_style
            || target_rail_telemetry != self.model.snapshot.rail_show_telemetry;
        let locale_changed = target_locale != self.model.snapshot.locale;

        // Also reload notification rules whenever Studio or hot-reload triggers a settings reload
        if !self.model.ephemeral {
            self.model.reload_notification_rules();
            if explicit_empty_reload {
                sync_day_night_scheduler_from_disk_deferred(dark);
            }
        }

        if !explicit_empty_reload
            && !theme_changed
            && !edge_changed
            && !rail_style_changed
            && !locale_changed
        {
            let _ = self.event_tx.send(DaemonEvent::ThemeReloaded {
                preset: self.model.snapshot.active_theme_preset.clone(),
                dark,
            });
            return Ok(());
        }

        if theme_changed || explicit_empty_reload {
            let cache_key = CssCacheKey::from_theme(&resolved);
            let rm = resolved.reduced_motion;
            let mut reparsed_dynamic = false;
            let next_provider = if !explicit_empty_reload
                && let Some(cached) = self.css_cache.get(&cache_key).cloned()
            {
                if let Some(pos) = self.dynamic_css_order.iter().position(|k| k == &cache_key) {
                    self.dynamic_css_order.remove(pos);
                }
                self.dynamic_css_order.push_back(cache_key);
                cached
            } else {
                reparsed_dynamic = true;
                let active_k = CssCacheKey::from_theme(&self.model.theme);
                while self.css_cache.len() >= MAX_DYNAMIC_CSS_CACHE_ENTRIES {
                    let evict_idx = self
                        .dynamic_css_order
                        .iter()
                        .position(|k| *k != active_k && *k != cache_key)
                        .or_else(|| self.dynamic_css_order.iter().position(|k| *k != cache_key));
                    let Some(idx) = evict_idx else {
                        break;
                    };
                    if let Some(oldest_k) = self.dynamic_css_order.remove(idx) {
                        self.css_cache.remove(&oldest_k);
                    }
                }
                let prov = gtk4::CssProvider::new();
                let errs_clone = Rc::clone(&self.css_errors);
                let pid = resolved.preset_id.clone();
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
                if let Some(pos) = self.dynamic_css_order.iter().position(|k| k == &cache_key) {
                    self.dynamic_css_order.remove(pos);
                }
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
            self.model.snapshot.active_theme_preset = resolved.preset_id.clone();
            self.model.snapshot.dark_mode = dark;
            if !self.model.ephemeral && !explicit_empty_reload && prev_dark != dark {
                notify_manual_polarity_change(dark);
            }
            self.model.user_state.appearance.preset = preset.id.to_string();
            self.model.user_state.appearance.dynamic_palette_active = target_dynamic;
            self.model.user_state.appearance.wallpaper_colors = target_dynamic;
            self.model.user_state.appearance.wallpaper_seed = Some(target_seed.to_hex());
            self.model.user_state.appearance.dynamic_variant = Some(target_variant.as_str().to_string());
            self.model.user_state.appearance.optical_frost_ring = stored_optical_frost;
            self.model.user_state.appearance.hue_nudge_deg = stored_hue_nudge;
            self.model.user_state.appearance.chroma_scale = stored_chroma_scale;
            self.model.user_state.appearance.color_mode = mode.as_str().to_string();
            self.model.user_state.appearance.eye_care = target_eye_care.as_str().to_string();
            self.model.user_state.appearance.reduced_motion = resolved.reduced_motion;
            self.model.user_state.appearance.font_scale = resolved.font_scale;
            self.model.user_state.appearance.corner_profile =
                (resolved.corner_profile != preset.corner_profile)
                    .then(|| resolved.corner_profile.as_str().to_string());
            self.model.user_state.appearance.icon_theme = resolved.icon_theme_override.clone();
            if let Some(op) = target_opacity {
                self.model.user_state.appearance.opacity = f64::from(op);
                self.model.user_state.appearance.custom_opacity = Some(true);
            } else if effective_params.clear_opacity_override || preset_switching {
                self.model.user_state.appearance.opacity = 0.95;
                self.model.user_state.appearance.custom_opacity = Some(false);
            }
        }

        if edge_changed {
            self.model.snapshot.rail_edge = target_edge;
            self.model.user_state.appearance.rail_edge = target_edge;
        }
        if rail_style_changed {
            self.model.snapshot.rail_style = target_rail_style;
            self.model.snapshot.rail_show_telemetry = target_rail_telemetry;
            self.model.user_state.appearance.rail_style = target_rail_style;
            self.model.user_state.appearance.rail_show_telemetry = target_rail_telemetry;
        }

        if locale_changed {
            self.model.snapshot.locale = target_locale;
            self.model.user_state.language.ui_language = target_locale.as_code().to_string();
            self.model.omni_data_gen = self.model.omni_data_gen.wrapping_add(1);
        }

        // Defer display-wide `GtkCssProvider` cascade onto the `16ms` coalesced housekeeping
        // timer when only theme/preset changed (explicit full reloads and edge/style/locale
        // transitions apply immediately), keeping single-click updates within one VSync frame
        // while preventing multi-preset storms from stalling synchronous RPCs.
        let in_theme_burst = theme_changed
            && !explicit_empty_reload
            && !edge_changed
            && !rail_style_changed
            && !locale_changed;
        if (theme_changed || explicit_empty_reload) && !in_theme_burst {
            self.flush_display_css_provider();
        }
        if theme_changed || explicit_empty_reload {
            crate::wayland_bridge::cancel_pending_gl_dmabuf_reclaim();
            self.last_theme_css_swap = Some(Instant::now());
        } else if (edge_changed || rail_style_changed || locale_changed)
            && crate::wayland_bridge::window_uses_gl_renderer(&self.rail.window)
        {
            crate::wayland_bridge::schedule_gl_dmabuf_reclaim();
        }

        if explicit_empty_reload
            || edge_changed
            || rail_style_changed
            || locale_changed
            || !in_theme_burst
        {
            // Reflow Spatial Rail (`debounce = false` when edge, rail style, or full reload runs!)
            let rebuilt_strips = self.rail.apply_geometry_and_edge(
                &self.model,
                !(explicit_empty_reload || edge_changed || rail_style_changed),
            );
            if self.is_quick_deck_open() {
                self.quick_deck.update_anchor(&self.model);
                self.quick_deck_anchor_dirty = false;
            } else if edge_changed {
                self.quick_deck_anchor_dirty = true;
            }
            if self.is_dynamic_island_open() {
                self.dynamic_island.update_anchor(&self.model);
                self.dynamic_island_anchor_dirty = false;
            } else if edge_changed {
                self.dynamic_island_anchor_dirty = true;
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

            if explicit_empty_reload {
                self.refresh_all_surfaces();
                self.rail.sync_dynamic_offsets();
                self.rail.queue_draw_all();
            } else if locale_changed {
                self.sync_visible_on_locale_change();
            } else if theme_changed || edge_changed || rail_style_changed {
                if rebuilt_strips {
                    self.rail.sync_non_strip_from_model(&self.model);
                } else {
                    self.rail.sync_from_model(&self.model);
                }
                if self.is_quick_deck_open() {
                    self.quick_deck.sync_theme_only(&self.model);
                }
            }
        }

        if (theme_changed || explicit_empty_reload) && self.wallpaper.is_using_procedural() {
            self.procedural_wallpaper_dirty = true;
            if explicit_empty_reload {
                let theme_clone = self.model.theme.clone();
                self.wallpaper.apply_wallpaper(None, &theme_clone, false);
                self.procedural_wallpaper_dirty = false;
            }
        }
        if !in_theme_burst {
            self.sync_compositor_blur_all();
        }

        // Persist `appearance.json` and `language.json` in non-ephemeral sessions (skip writing
        // back on `explicit_empty_reload` since we just hydrated from disk).
        if !self.model.ephemeral {
            if !explicit_empty_reload && (theme_changed || edge_changed || rail_style_changed) {
                let app_path = AppearanceConfigFile::default_path();
                let mut app_cfg = AppearanceConfigFile::load_from(&app_path);
                app_cfg.preset = preset.id.to_string();
                app_cfg.dynamic_palette_active = target_dynamic;
                app_cfg.wallpaper_colors = target_dynamic;
                app_cfg.wallpaper_seed = Some(target_seed.to_hex());
                app_cfg.dynamic_variant = Some(target_variant.as_str().to_string());
                app_cfg.optical_frost_ring = stored_optical_frost;
                app_cfg.hue_nudge_deg = stored_hue_nudge;
                app_cfg.chroma_scale = stored_chroma_scale;
                app_cfg.color_mode = self.model.theme.mode.as_str().to_string();
                app_cfg.eye_care = self.model.theme.eye_care.as_str().to_string();
                // Only pin `corner_profile` when it diverges from the active preset's native
                // default so factory defaults & preset switches never stick as manual overrides.
                app_cfg.corner_profile = (resolved.corner_profile != preset.corner_profile)
                    .then(|| resolved.corner_profile.as_str().to_string());
                app_cfg.reduced_motion = self.model.theme.reduced_motion;
                if let Some(op) = target_opacity {
                    app_cfg.opacity = f64::from(op);
                    app_cfg.custom_opacity = Some(true);
                } else if effective_params.clear_opacity_override || preset_switching {
                    app_cfg.opacity = 0.95;
                    app_cfg.custom_opacity = Some(false);
                }
                app_cfg.font_scale = self.model.theme.font_scale;
                app_cfg.rail_edge = self.model.snapshot.rail_edge;
                app_cfg.rail_style = self.model.snapshot.rail_style;
                app_cfg.rail_show_telemetry = self.model.snapshot.rail_show_telemetry;
                let _ = app_cfg.save_to(&app_path);
            }
            if !explicit_empty_reload && locale_changed {
                let lang_path = LanguageConfigFile::default_path();
                let mut lang_cfg = LanguageConfigFile::load_from(&lang_path);
                lang_cfg.ui_language = target_locale.as_code().to_string();
                let _ = lang_cfg.save_to(&lang_path);
            }
            if theme_changed || explicit_empty_reload {
                self.backend.send(BackendCommand::WriteCrossAppThemePair {
                    dark: Box::new(dark_theme),
                    light: Box::new(light_theme),
                    active_is_dark: dark,
                });
                self.backend.send(BackendCommand::StageSyncTheme(Box::new(
                    niridesk_ipc::stage::StageRequest::SetTheme {
                        preset_id: resolved.preset_id.clone(),
                        dark,
                        eye_care: Some(resolved.eye_care.as_str().to_string()),
                        corner_profile: Some(resolved.corner_profile.as_str().to_string()),
                        reduced_motion: resolved.reduced_motion,
                        opacity_override: resolved.opacity_override,
                        optical_frost_ring: resolved.optical_frost_ring,
                        dynamic_seed_hex: target_dynamic.then(|| target_seed.to_hex()),
                        dynamic_variant: target_dynamic
                            .then(|| target_variant.as_str().to_string()),
                        hue_nudge_deg: stored_hue_nudge.unwrap_or(0.0),
                        chroma_scale: stored_chroma_scale.unwrap_or(1.0),
                    },
                )));
            }
            if edge_changed || explicit_empty_reload {
                self.backend.send(BackendCommand::StageSyncTheme(Box::new(
                    niridesk_ipc::stage::StageRequest::SetRailEdge {
                        edge: target_edge.as_slug().to_string(),
                    },
                )));
            }
            self.sync_stage_rail_if_changed();
            if explicit_empty_reload {
                // Full `Super+Ctrl+R` desktop hot-reload: refresh wallpaper display prefs, Niri
                // KDL config, performance policy, idle power timers, and installed `.desktop` apps.
                let st = niridesk_sys::WallpaperStateFile::load_default();
                let key = st
                    .selection
                    .as_ref()
                    .map(|s| s.path.as_str())
                    .or(self.model.snapshot.wallpaper_path.as_deref());
                let eff_wp = st.effective_display_for(key);
                self.model.wallpaper_display = eff_wp.clone();
                self.wallpaper.apply_display_prefs(eff_wp);
                self.backend.send(BackendCommand::WallpaperReloadDisplay);
                self.backend.send(BackendCommand::ReloadPerformancePolicy);
                self.backend.send(BackendCommand::ReloadPowerTimers);
                self.backend.send(BackendCommand::RefreshDesktopApps);
                self.backend.send(BackendCommand::ReloadNiriConfig);

                let loc = self.model.locale();
                self.present_osd(&OsdPayload::Custom {
                    icon: "view-refresh-symbolic".to_string(),
                    label: tr(loc, "桌面组件与配置已重载", "Desktop Components Reloaded")
                        .to_string(),
                    progress: None,
                });
            }
        }

        if theme_changed || explicit_empty_reload {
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

    pub(super) fn has_pending_theme_housekeeping(&self) -> bool {
        self.applied_display_css_provider != self.css_provider
            || self.procedural_wallpaper_dirty
            || self.idle_theme_trim_scheduled
    }

    pub(super) fn flush_procedural_wallpaper_if_dirty(&mut self) {
        if !self.procedural_wallpaper_dirty {
            return;
        }
        self.procedural_wallpaper_dirty = false;
        if self.wallpaper.is_using_procedural()
            && self.wallpaper.window.is_visible()
            && self.wallpaper.window.is_mapped()
        {
            let theme = self.model.theme.clone();
            self.wallpaper.apply_wallpaper(None, &theme, false);
        }
    }

    fn flush_css_phase(&mut self) -> bool {
        let mut flushed_css = false;
        if self.applied_display_css_provider != self.css_provider {
            flushed_css = true;
            self.flush_display_css_provider();
            self.rail.apply_geometry_and_edge(&self.model, true);
            // Pure theme/CSS swaps only need palette sync + redraw; full widget rebuilds
            // (`sync_from_model`) churn icons/Pango/GL atlases and inflate swapchain DMA-BUFs.
            self.rail.sync_theme_only(&self.model);
            if self.open_interactive.contains("niridesk-deck") {
                self.quick_deck.sync_theme_only(&self.model);
            }
            self.sync_compositor_blur_all();
        }
        if flushed_css && crate::wayland_bridge::window_uses_gl_renderer(&self.rail.window) {
            crate::wayland_bridge::schedule_gl_dmabuf_reclaim();
        }
        flushed_css
    }

    /// Run Phase 1 of deferred theme housekeeping (display CSS cascade + Rail/QuickDeck sync + blur)
    /// and return `true` when a visible procedural wallpaper repaint should run on a separate
    /// follow-up `LOW`-priority tick so the two repaints never stack inside one main-loop frame.
    pub(super) fn flush_deferred_theme_housekeeping_step(&mut self) -> bool {
        let flushed_css = self.flush_css_phase();
        if self.idle_theme_trim_scheduled {
            self.idle_theme_trim_scheduled = false;
            schedule_coalesced_allocator_trim();
        }
        if self.procedural_wallpaper_dirty {
            let needs_visible_repaint = self.wallpaper.is_using_procedural()
                && self.wallpaper.window.is_visible()
                && self.wallpaper.window.is_mapped();
            if !needs_visible_repaint {
                self.procedural_wallpaper_dirty = false;
                return false;
            }
            if flushed_css {
                return true;
            }
            self.flush_procedural_wallpaper_if_dirty();
        }
        false
    }

    /// Synchronously flush both deferred housekeeping phases and any coalesced allocator trim so
    /// `MonkeyAction::HealthMetrics` always measures settled RSS and CSS warnings.
    pub(super) fn flush_deferred_theme_housekeeping_sync(&mut self) {
        let _ = self.flush_css_phase();
        self.flush_procedural_wallpaper_if_dirty();
        if self.idle_theme_trim_scheduled {
            self.idle_theme_trim_scheduled = false;
            trim_allocator_memory();
        }
        cancel_and_flush_allocator_trim();
    }
}

pub(super) fn schedule_deferred_theme_housekeeping(rc_coord: &Rc<RefCell<ShellCoordinator>>) {
    super::stage_rail_bridge::schedule_or_cancel_eco_idle_trim(rc_coord);
    if !rc_coord.borrow().has_pending_theme_housekeeping() {
        return;
    }
    if let Some(prev) = rc_coord.borrow_mut().css_apply_timer.take() {
        prev.remove();
    }
    let weak = Rc::downgrade(rc_coord);
    let src = glib::source::timeout_add_local_full(
        Duration::from_millis(24),
        glib::Priority::LOW,
        move || {
            let Some(strong) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let needs_wp = {
                let mut guard = strong.borrow_mut();
                guard.css_apply_timer = None;
                guard.flush_deferred_theme_housekeeping_step()
            };
            if needs_wp {
                let wp_weak = Rc::downgrade(&strong);
                let wp_src = glib::source::timeout_add_local_full(
                    Duration::from_millis(32),
                    glib::Priority::LOW,
                    move || {
                        let Some(s) = wp_weak.upgrade() else {
                            return glib::ControlFlow::Break;
                        };
                        let mut g = s.borrow_mut();
                        g.css_apply_timer = None;
                        g.flush_procedural_wallpaper_if_dirty();
                        glib::ControlFlow::Break
                    },
                );
                strong.borrow_mut().css_apply_timer = Some(wp_src);
            }
            glib::ControlFlow::Break
        },
    );
    rc_coord.borrow_mut().css_apply_timer = Some(src);
}

#[cfg(test)]
mod tests {
    use niridesk_design::default_preset;

    use super::*;

    #[test]
    fn css_cache_key_differentiates_all_visual_overrides() {
        let preset = default_preset();
        let base = preset.resolve_with_overrides(
            ColorMode::Dark,
            EyeCareMode::Comfort,
            false,
            Some(0.9),
            Some(1.0),
        );
        let alt_eye = preset.resolve_with_overrides(
            ColorMode::Dark,
            EyeCareMode::Standard,
            false,
            Some(0.9),
            Some(1.0),
        );
        let alt_scale = preset.resolve_with_overrides(
            ColorMode::Dark,
            EyeCareMode::Comfort,
            false,
            Some(0.9),
            Some(1.15),
        );
        let alt_corner = base
            .clone()
            .with_corner_profile(CornerProfile::TechnicalChamfer);

        let k_base = CssCacheKey::from_theme(&base);
        assert_ne!(k_base, CssCacheKey::from_theme(&alt_eye));
        assert_ne!(k_base, CssCacheKey::from_theme(&alt_scale));
        assert_ne!(k_base, CssCacheKey::from_theme(&alt_corner));
    }

    #[test]
    fn explicit_empty_reload_predicate_tracks_all_fields() {
        assert!(ThemeUpdateParams::default().is_explicit_empty_reload());
        assert!(
            !ThemeUpdateParams {
                reduced_motion: Some(true),
                ..ThemeUpdateParams::default()
            }
            .is_explicit_empty_reload()
        );
        assert!(
            !ThemeUpdateParams {
                clear_opacity_override: true,
                ..ThemeUpdateParams::default()
            }
            .is_explicit_empty_reload()
        );
        assert!(
            !ThemeUpdateParams {
                corner_profile: Some("soft_tactile".to_string()),
                ..ThemeUpdateParams::default()
            }
            .is_explicit_empty_reload()
        );
    }

    #[test]
    fn disk_reload_font_sync_persists_across_subsequent_incremental_toggle() {
        let mut appearance =
            niridesk_sys::apps_and_store::state_store::MigratedAppearanceState::default();
        let disk_cfg = AppearanceConfigFile {
            font: "IBM Plex Sans".to_string(),
            mono_font: "FiraCode Nerd Font".to_string(),
            mono_size: 13.0,
            icon_theme: Some("Tela-dark".to_string()),
            ..AppearanceConfigFile::default()
        };

        sync_appearance_fonts_from_disk(&mut appearance, &disk_cfg);
        let (ui_ov, mono_ov, mono_sz_ov) = resolve_font_overrides_from_appearance(&appearance);
        assert_eq!(ui_ov, Some("IBM Plex Sans"));
        assert_eq!(mono_ov, Some("FiraCode Nerd Font"));
        assert_eq!(mono_sz_ov, Some(13.0));
        assert_eq!(appearance.icon_theme.as_deref(), Some("Tela-dark"));

        // Resetting on disk back to defaults clears overrides on the next incremental toggle too.
        let reset_cfg = AppearanceConfigFile::default();
        sync_appearance_fonts_from_disk(&mut appearance, &reset_cfg);
        let (ui_ov2, mono_ov2, mono_sz_ov2) = resolve_font_overrides_from_appearance(&appearance);
        assert_eq!(ui_ov2, None);
        assert_eq!(mono_ov2, None);
        assert_eq!(mono_sz_ov2, None);
        assert_eq!(appearance.icon_theme, None);
    }

    #[test]
    fn day_night_scheduler_off_mode_never_triggers_and_stays_inactive() {
        let mut sched = DayNightSchedulerState::default();
        assert!(!sched.is_active());
        assert_eq!(sched.evaluate(12 * 60, 100, true), None);
        assert_eq!(sched.evaluate(23 * 60, 100, false), None);
        sched.record_manual_polarity_change(12 * 60, 100, true);
        assert_eq!(sched.override_latched_window(), None);
    }

    #[test]
    fn day_night_scheduler_fixed_clock_transitions_and_manual_override_latch() {
        let mut sched = DayNightSchedulerState::default();
        sched.set_schedule(DayNightSchedule::FixedClock {
            day_start_min: 7 * 60,
            night_start_min: 19 * 60,
        });
        assert!(sched.is_active());

        // Inside day window while dark -> switch to light (`Some(false)`).
        assert_eq!(sched.evaluate(10 * 60, 150, true), Some(false));
        assert_eq!(sched.evaluate(10 * 60 + 1, 150, false), None);

        // User manually toggles dark at 11:00 inside day window -> latch Day (`ColorMode::Light`).
        sched.record_manual_polarity_change(11 * 60, 150, true);
        assert_eq!(sched.override_latched_window(), Some(ColorMode::Light));

        // Repeated ticks inside the same Day window do NOT fight the user.
        assert_eq!(sched.evaluate(11 * 60 + 1, 150, true), None);
        assert_eq!(sched.evaluate(18 * 60 + 59, 150, true), None);

        // Crossing sunset (19:00) auto-clears the latch and follows Night (`ColorMode::Dark`).
        assert_eq!(sched.evaluate(19 * 60, 150, true), None);
        assert_eq!(sched.override_latched_window(), None);
        assert_eq!(sched.evaluate(19 * 60 + 1, 150, false), Some(true));

        // User manually switches back to match Night clears a Night override latch.
        sched.record_manual_polarity_change(21 * 60, 150, false);
        assert_eq!(sched.override_latched_window(), Some(ColorMode::Dark));
        assert_eq!(sched.evaluate(22 * 60, 150, false), None);
        sched.record_manual_polarity_change(22 * 60 + 5, 150, true);
        assert_eq!(sched.override_latched_window(), None);

        // Changing schedule clears any stale latch immediately.
        sched.record_manual_polarity_change(23 * 60, 150, false);
        assert_eq!(sched.override_latched_window(), Some(ColorMode::Dark));
        sched.set_schedule(DayNightSchedule::FixedClock {
            day_start_min: 6 * 60,
            night_start_min: 20 * 60,
        });
        assert_eq!(sched.override_latched_window(), None);
    }

    #[test]
    fn day_night_scheduler_handles_midnight_wrap_and_solar_polar_extremes() {
        // Midnight wrap: Light from 22:00..06:00.
        let mut wrap = DayNightSchedulerState::default();
        wrap.set_schedule(DayNightSchedule::FixedClock {
            day_start_min: 22 * 60,
            night_start_min: 6 * 60,
        });
        assert_eq!(wrap.evaluate(23 * 60, 200, true), Some(false));
        wrap.record_manual_polarity_change(23 * 60 + 30, 200, true);
        assert_eq!(wrap.evaluate(60, 201, true), None);
        // Boundary at 06:00 flips window to Dark and clears latch.
        assert_eq!(wrap.evaluate(6 * 60, 201, false), Some(true));
        assert_eq!(wrap.override_latched_window(), None);

        // Polar Day (Arctic summer solstice): constant Light, manual latch respected.
        let mut polar = DayNightSchedulerState::default();
        polar.set_schedule(DayNightSchedule::SolarLatitude { latitude_deg: 78.0 });
        assert_eq!(polar.evaluate(12 * 60, 172, true), Some(false));
        polar.record_manual_polarity_change(12 * 60 + 5, 172, true);
        assert_eq!(polar.evaluate(23 * 60, 172, true), None);
        // Polar Night (Arctic winter solstice) crosses into Dark window and clears latch.
        assert_eq!(polar.evaluate(12 * 60, 355, false), Some(true));
        assert_eq!(polar.override_latched_window(), None);
    }

    #[test]
    fn day_night_scheduler_sync_from_disk_handles_missing_corrupt_symlink_and_mtime() {
        let dir = std::env::temp_dir().join(format!(
            "niridesk-solar-sched-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("day-night-schedule.json");
        let mut sched = DayNightSchedulerState::default();
        assert!(!sched.sync_from_disk(&path));
        assert!(!sched.is_active());

        let fixed = DayNightSchedule::FixedClock {
            day_start_min: 7 * 60,
            night_start_min: 19 * 60,
        };
        niridesk_design::save_day_night_schedule(&path, &fixed).unwrap();
        assert!(sched.sync_from_disk(&path));
        assert_eq!(sched.schedule(), fixed);
        // Unchanged mtime skips reload.
        assert!(!sched.sync_from_disk(&path));

        // Corrupt file degrades safely to Off.
        fs::write(&path, "{broken").unwrap();
        sched.file_seen = false;
        assert!(sched.sync_from_disk(&path));
        assert!(!sched.is_active());

        // Symlink rejected -> degrades safely to Off.
        let link = dir.join("link.json");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(!sched.sync_from_disk(&link));
        assert!(!sched.is_active());

        let _ = fs::remove_dir_all(&dir);
    }
}
