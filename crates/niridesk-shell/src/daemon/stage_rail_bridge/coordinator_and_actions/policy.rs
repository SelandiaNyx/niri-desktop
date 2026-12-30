//! Residence policy decisions, `NIRIDESK_DISABLE_STAGE_*` environment toggle parsing, and
//! `EcoOnDemand` deep memory reclaim scheduling for `niridesk-shell`.
//!
//! # Responsibilities
//! - Decide overlay `unrealize` eligibility and retire delays per [`StageUiResidencePolicy`].
//! - Parse `NIRIDESK_DISABLE_STAGE_OSD` and `NIRIDESK_DISABLE_STAGE_TOOLTIP` fallback flags.
//! - Evict inactive CSS providers, unrealize hidden windows, and trim allocator arenas after
//!   [`ECO_IDLE_DEEP_RECLAIM_DELAY`] of zero open interactive overlays in `EcoOnDemand` mode.
//!
//! # Safety & Invariants
//! - Timer callbacks capture `Rc::downgrade(rc_coord)` so tearing down the coordinator cancels
//!   reclaim safely without retaining a reference cycle.
//! - Replacing a pending timer drops the coordinator borrow before calling `remove_source_if_live`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::StageUiResidencePolicy;

use super::super::super::{ShellCoordinator, remove_source_if_live};
use super::super::super::reclaim_budget::trim_allocator_memory;
use super::super::super::theme_engine::CssCacheKey;

/// Decide whether a hidden interactive overlay window should be `unrealize`d after retirement under
/// the active [`StageUiResidencePolicy`].
pub(crate) fn should_unrealize_overlay_on_retire(
    policy: StageUiResidencePolicy,
    surface_key: &str,
) -> bool {
    match policy {
        StageUiResidencePolicy::BalancedResident | StageUiResidencePolicy::EcoOnDemand => true,
        StageUiResidencePolicy::UltraLowLatency => {
            // Keep the 4 high-frequency interactive surfaces pre-realized for sub-millisecond
            // summoning while still freeing rare dialogs (`polkit`, `power`) when closed.
            !matches!(
                surface_key,
                "niridesk-omniray" | "niridesk-deck" | "niridesk-notifications" | "niridesk-ai"
            )
        }
    }
}

/// Delay between `set_visible(false)` and `WidgetExt::unrealize` for hidden interactive overlays.
pub(crate) const fn overlay_retire_unrealize_delay(policy: StageUiResidencePolicy) -> Duration {
    match policy {
        StageUiResidencePolicy::EcoOnDemand => Duration::from_millis(120),
        StageUiResidencePolicy::BalancedResident => Duration::from_millis(350),
        StageUiResidencePolicy::UltraLowLatency => Duration::from_millis(350),
    }
}

/// Idle grace period before `EcoOnDemand` deep-reclaims cached CSS providers and hidden surfaces.
pub(crate) const ECO_IDLE_DEEP_RECLAIM_DELAY: Duration = Duration::from_secs(30);

/// Parse a boolean env toggle (`"1"` or `"true"`, case-insensitive).
pub(crate) fn env_flag_enabled(val: Option<&str>) -> bool {
    val.is_some_and(|v| {
        let t = v.trim();
        t == "1" || t.eq_ignore_ascii_case("true")
    })
}

pub(crate) fn stage_osd_disabled_from_env() -> bool {
    env_flag_enabled(std::env::var("NIRIDESK_DISABLE_STAGE_OSD").ok().as_deref())
}

pub(crate) fn stage_tooltip_disabled_from_env() -> bool {
    env_flag_enabled(
        std::env::var("NIRIDESK_DISABLE_STAGE_TOOLTIP")
            .ok()
            .as_deref(),
    )
}

/// Pure predicate deciding whether the 30 s `EcoOnDemand` deep-reclaim timer should be armed.
pub(super) const fn should_arm_eco_idle_trim(
    ephemeral: bool,
    policy: StageUiResidencePolicy,
    open_interactive_empty: bool,
) -> bool {
    !ephemeral
        && matches!(policy, StageUiResidencePolicy::EcoOnDemand)
        && open_interactive_empty
}

impl ShellCoordinator {
    /// Deep memory reclaim executed after 30 s of zero open interactive overlays in `EcoOnDemand`
    /// mode: evicts non-active CSS providers, unrealizes any hidden realized windows, triggers GL
    /// DMA-BUF reclaim, and trims glibc arenas while keeping IPC, D-Bus, and hotkeys 100% live.
    pub(crate) fn run_eco_idle_deep_reclaim(&mut self) {
        if self.residence_policy != StageUiResidencePolicy::EcoOnDemand
            || !self.open_interactive.is_empty()
        {
            return;
        }
        // Keep ONLY the currently active display CSS provider in `css_cache`.
        let active_key = CssCacheKey::from_theme(&self.model.theme);
        self.css_cache.retain(|k, _| *k == active_key);
        self.dynamic_css_order.retain(|k| *k == active_key);

        let mut any_gl = false;
        let hidden_candidates = [
            &self.quick_deck.window,
            &self.dynamic_island.window,
            &self.rail_tooltip.window,
            &self.omniray.window,
            &self.notif_drawer.window,
            &self.ai_drawer.window,
            &self.power.window,
            &self.polkit.window,
            &self.osd.window,
            &self.toast.window,
        ];
        for win in hidden_candidates {
            if !win.is_visible() && !win.is_mapped() && win.is_realized() {
                if let Some(ref mut mgr) = self.blur_mgr {
                    mgr.release_window_blur(win.upcast_ref());
                }
                if crate::wayland_bridge::window_uses_gl_renderer(win) {
                    any_gl = true;
                }
                WidgetExt::unrealize(win);
            }
        }
        if self.wallpaper.renderer_active()
            && !self.wallpaper.window.is_visible()
            && !self.wallpaper.window.is_mapped()
            && self.wallpaper.window.is_realized()
        {
            if crate::wayland_bridge::window_uses_gl_renderer(&self.wallpaper.window) {
                any_gl = true;
            }
            WidgetExt::unrealize(&self.wallpaper.window);
        }
        if any_gl {
            crate::wayland_bridge::schedule_gl_dmabuf_reclaim();
        }
        trim_allocator_memory();
    }
}

/// Arm or cancel the 30 s `EcoOnDemand` deep-reclaim timer based on current policy & open overlays.
pub(crate) fn schedule_or_cancel_eco_idle_trim(rc_coord: &Rc<RefCell<ShellCoordinator>>) {
    let (mut prev, should_arm) = {
        let mut guard = rc_coord.borrow_mut();
        let prev = guard.eco_idle_trim_timer.take();
        let should_arm = should_arm_eco_idle_trim(
            guard.model.ephemeral,
            guard.residence_policy,
            guard.open_interactive.is_empty(),
        );
        (prev, should_arm)
    };
    remove_source_if_live(&mut prev);
    if !should_arm {
        return;
    }
    let weak = Rc::downgrade(rc_coord);
    let src = glib::timeout_add_local_once(ECO_IDLE_DEEP_RECLAIM_DELAY, move || {
        let Some(strong) = weak.upgrade() else {
            return;
        };
        let mut guard = strong.borrow_mut();
        guard.eco_idle_trim_timer = None;
        guard.run_eco_idle_deep_reclaim();
    });
    rc_coord.borrow_mut().eco_idle_trim_timer = Some(src);
}
