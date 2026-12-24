//! `ShellCoordinator` Stage sync hooks, `StageUiResidencePolicy` deep reclaim timer, and
//! interactive [`StageRailAction`] event routing.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::StageUiResidencePolicy;
use niridesk_ipc::stage::{
    StageRailAction, StageRailOutputPolicy, StageRequest, encode_rgba_base64,
};
use niridesk_ipc::{MediaCommand, OsdPayload, ShellSurface, StudioTab, SurfaceAction, UiLocale};

use super::super::ShellCoordinator;
use super::super::reclaim_budget::trim_allocator_memory;
use super::super::theme_engine::CssCacheKey;
use super::super::ui_events::handle_ui_event;
use super::icon_raster::{
    resolve_app_icon_rgba8, resolve_sni_tray_icon_rgba8, resolve_ui_slot_icon_rgba8,
};
use super::state_projection::{build_stage_rail_state, build_stage_set_theme_request};
use crate::state::{BackendCommand, QuickDeckSection, UiEvent};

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
    env_flag_enabled(std::env::var("NIRIDESK_DISABLE_STAGE_TOOLTIP").ok().as_deref())
}

impl ShellCoordinator {
    /// `true` when `Micro-OSD` should render on `niridesk-stage`'s single EGL context.
    pub(crate) fn stage_osd_delegated(&self) -> bool {
        !self.model.ephemeral && self.stage_rail_active && !self.stage_osd_disabled
    }

    /// `true` when `Rail Tooltip` should render on `niridesk-stage`'s single EGL context.
    pub(crate) fn stage_tooltip_delegated(&self) -> bool {
        !self.model.ephemeral && self.stage_rail_active && !self.stage_tooltip_disabled
    }

    /// Display a `Micro-OSD` payload via `niridesk-stage-osd` when active (or GTK4 fallback).
    pub(crate) fn present_osd(&self, payload: &OsdPayload) {
        if self.stage_osd_delegated() {
            if self.osd.is_active() {
                self.osd.hide_immediately();
            }
            let mon_h = crate::surfaces::resolve_monitor_height_px();
            let state = crate::surfaces::osd::project_osd_payload_to_stage(
                payload,
                self.model.locale(),
                mon_h,
                1400,
            );
            self.backend
                .send(BackendCommand::StageRequest(Box::new(StageRequest::ShowOsd {
                    state: Box::new(state),
                })));
        } else {
            self.osd.show_payload(payload);
        }
    }

    /// Display a Desktop Mode OSD pill via `niridesk-stage-osd` when active (or GTK4 fallback).
    pub(crate) fn present_desktop_mode_osd(&self, mode_key: &str, locale: UiLocale) {
        if self.stage_osd_delegated() {
            if self.osd.is_active() {
                self.osd.hide_immediately();
            }
            let mon_h = crate::surfaces::resolve_monitor_height_px();
            let state = crate::surfaces::osd::project_desktop_mode_to_stage_osd(
                mode_key, locale, mon_h, 1400,
            );
            self.backend
                .send(BackendCommand::StageRequest(Box::new(StageRequest::ShowOsd {
                    state: Box::new(state),
                })));
        } else {
            self.osd.show_desktop_mode(mode_key, locale);
        }
    }

    /// Sync current Niri primary/focused output hints to `niridesk-stage`'s `OutputManager`.
    pub(crate) fn sync_stage_output_policy(&self) {
        if self.model.ephemeral || !self.stage_rail_active {
            return;
        }
        let focused = self
            .model
            .niri
            .focused_workspace()
            .and_then(|w| w.output.clone());
        let primary = focused.clone().or_else(|| {
            self.model
                .niri
                .workspaces
                .iter()
                .find_map(|w| w.output.clone())
        });
        self.backend
            .send(BackendCommand::StageRequest(Box::new(
                StageRequest::SetOutputPolicy {
                    policy: StageRailOutputPolicy::Primary,
                    primary_output: primary,
                    focused_output: focused,
                },
            )));
    }

    /// Push `StageRailState` to `niridesk-stage --role full` ONLY when active AND state actually
    /// mutated since the previous sync (enforcing strict Idle 0 FPS on the Stage side).
    pub(crate) fn sync_stage_rail_if_changed(&mut self) {
        if self.model.ephemeral || !self.stage_rail_active {
            return;
        }
        let next = build_stage_rail_state(&self.model);
        if self.last_stage_rail_state.as_ref() == Some(&next) {
            return;
        }
        self.last_stage_rail_state = Some(next.clone());
        self.backend
            .send(BackendCommand::StageSyncRailState(Box::new(next)));
    }

    /// Handle `StageRailStateChanged { active }` handoff between `niridesk-stage --role full`
    /// and GTK4's 5-island `SpatialRailSurface`.
    pub(crate) fn handle_stage_rail_lifecycle(&mut self, active: bool) {
        if self.model.ephemeral {
            return;
        }
        self.stage_rail_active = active;
        self.rail_tooltip
            .set_stage_delegated(self.stage_tooltip_delegated());
        if active {
            // Push theme, edge, and initial metadata-only rail state BEFORE suspending GTK4 islands
            // so Stage renders its first optical rail frame with zero visual gap.
            self.last_stage_rail_state = None;
            let theme_req = build_stage_set_theme_request(&self.model);
            self.backend
                .send(BackendCommand::StageSyncTheme(Box::new(theme_req)));
            self.backend.send(BackendCommand::StageSyncTheme(Box::new(
                StageRequest::SetRailEdge {
                    edge: self.model.snapshot.rail_edge.as_slug().to_string(),
                },
            )));
            self.sync_stage_output_policy();
            self.sync_stage_rail_if_changed();
            self.rail.set_stage_suspended(true);
            self.sync_compositor_blur_all();
        } else {
            // Automatic seamless fallback to GTK4 5-island Spatial Rail if Stage exits/crashes.
            self.last_stage_rail_state = None;
            self.rail.set_stage_suspended(false);
            self.rail.sync_from_model(&self.model);
            self.rail.sync_dynamic_offsets();
            self.sync_compositor_blur_all();
        }
    }

    /// Fulfill `StageEvent::NeedTrayIcon { item_id, icon_hash, target_px }` strictly on Stage cache
    /// miss or HiDPI output scale change, supporting themed UI symbolic/brand icons (`"ui:<slot>"`),
    /// real `.desktop` running-app icons (`"app:<app_id>"`), and SNI tray icons.
    pub(crate) fn handle_stage_need_tray_icon(
        &mut self,
        item_id: &str,
        icon_hash: u64,
        target_px: u16,
    ) {
        if self.model.ephemeral || !self.stage_rail_active {
            return;
        }
        let resolved = if let Some(slot) = item_id.strip_prefix("ui:") {
            resolve_ui_slot_icon_rgba8(&self.model, slot, target_px)
        } else if let Some(app_key) = item_id.strip_prefix("app:") {
            resolve_app_icon_rgba8(&self.model, app_key, target_px)
        } else {
            self.model
                .tray_items
                .iter()
                .find(|it| it.registered_id == item_id)
                .and_then(|item| resolve_sni_tray_icon_rgba8(item, target_px))
        };
        let Some((w, h, rgba)) = resolved else {
            return;
        };
        let rgba_b64 = encode_rgba_base64(&rgba);
        self.backend.send(BackendCommand::StageUploadTrayIcon {
            icon_hash,
            width: w,
            height: h,
            rgba_b64,
        });
    }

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
        if self.wallpaper_external_active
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
    let should_arm = {
        let mut guard = rc_coord.borrow_mut();
        if let Some(prev) = guard.eco_idle_trim_timer.take() {
            prev.remove();
        }
        !guard.model.ephemeral
            && guard.residence_policy == StageUiResidencePolicy::EcoOnDemand
            && guard.open_interactive.is_empty()
    };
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

/// Route an interactive [`StageRailAction`] received from `niridesk-stage --role full` into
/// `ShellCoordinator`'s existing UI event pipeline.
pub(crate) fn handle_stage_rail_action(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    action: StageRailAction,
) {
    match action {
        StageRailAction::OpenLauncher => {
            handle_ui_event(
                rc_coord,
                UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Toggle,
                },
            );
        }
        StageRailAction::OpenStudioAppearance => {
            handle_ui_event(
                rc_coord,
                UiEvent::Surface {
                    surface: ShellSurface::Studio(Some(StudioTab::Appearance)),
                    action: SurfaceAction::Open,
                },
            );
        }
        StageRailAction::BarToggle => {
            handle_ui_event(rc_coord, UiEvent::BarToggle);
        }
        StageRailAction::FocusWorkspace { idx } => {
            handle_ui_event(rc_coord, UiEvent::FocusWorkspaceIndex(idx));
        }
        StageRailAction::StepWorkspace { delta } => {
            handle_ui_event(rc_coord, UiEvent::StepWorkspace(delta));
        }
        StageRailAction::FocusWindow { window_id } => {
            handle_ui_event(rc_coord, UiEvent::FocusWindow(window_id));
        }
        StageRailAction::CloseWindow { window_id } => {
            handle_ui_event(rc_coord, UiEvent::CloseWindow(window_id));
        }
        StageRailAction::ToggleClockDrawer | StageRailAction::OpenNotifications => {
            handle_ui_event(
                rc_coord,
                UiEvent::Surface {
                    surface: ShellSurface::Notifications,
                    action: SurfaceAction::Toggle,
                },
            );
        }
        StageRailAction::ToggleDnd => {
            handle_ui_event(rc_coord, UiEvent::ToggleDnd);
        }
        StageRailAction::ToggleRecording => {
            handle_ui_event(rc_coord, UiEvent::ToggleScreenRecord);
        }
        StageRailAction::OpenCastMenu => {
            handle_ui_event(rc_coord, UiEvent::OpenCastMenu);
        }
        StageRailAction::ToggleOverview => {
            handle_ui_event(rc_coord, UiEvent::ToggleOverview);
        }
        StageRailAction::MediaPlayPause => {
            handle_ui_event(rc_coord, UiEvent::MediaControl(MediaCommand::PlayPause));
        }
        StageRailAction::ToggleMediaIsland => {
            handle_ui_event(rc_coord, UiEvent::DynamicIslandRailClick);
        }
        StageRailAction::HoverMediaIsland { entered } => {
            handle_ui_event(rc_coord, UiEvent::DynamicIslandRailHover(entered));
        }
        StageRailAction::HoverTargetChanged {
            target,
            anchor_x,
            anchor_y,
        } => {
            handle_ui_event(
                rc_coord,
                UiEvent::StageRailHoverChanged {
                    target,
                    anchor_x,
                    anchor_y,
                },
            );
        }
        StageRailAction::OpenQuickDeck => {
            handle_ui_event(rc_coord, UiEvent::OpenQuickDeck(QuickDeckSection::None));
        }
        StageRailAction::OpenQuickDeckSection { section } => {
            if section == "wireless" {
                let (already_open, expanded_other) = {
                    let guard = rc_coord.borrow();
                    (
                        guard.is_quick_deck_open(),
                        guard.quick_deck.expanded_section() != QuickDeckSection::None,
                    )
                };
                if already_open && expanded_other {
                    {
                        let guard = rc_coord.borrow();
                        guard.quick_deck.collapse_expanders();
                        guard.quick_deck.grab_initial_focus();
                    }
                    handle_ui_event(rc_coord, UiEvent::RefreshWirelessBatteries);
                } else {
                    handle_ui_event(rc_coord, UiEvent::OpenQuickDeck(QuickDeckSection::None));
                    if rc_coord.borrow().is_quick_deck_open() {
                        handle_ui_event(rc_coord, UiEvent::RefreshWirelessBatteries);
                    }
                }
            } else {
                let sec = match section.as_str() {
                    "audio" => QuickDeckSection::Audio,
                    "wifi" => QuickDeckSection::Wifi,
                    "bluetooth" => QuickDeckSection::Bluetooth,
                    _ => QuickDeckSection::None,
                };
                handle_ui_event(rc_coord, UiEvent::OpenQuickDeck(sec));
            }
        }
        StageRailAction::OpenAiDrawer => {
            handle_ui_event(
                rc_coord,
                UiEvent::Surface {
                    surface: ShellSurface::AiDrawer,
                    action: SurfaceAction::Toggle,
                },
            );
        }
        StageRailAction::OpenPowerMenu => {
            handle_ui_event(
                rc_coord,
                UiEvent::Surface {
                    surface: ShellSurface::PowerMenu,
                    action: SurfaceAction::Toggle,
                },
            );
        }
        StageRailAction::OpenStudioCard { tab, card_id } => {
            if let Some(parsed_tab) = StudioTab::from_slug(&tab) {
                handle_ui_event(
                    rc_coord,
                    UiEvent::OpenStudioCard {
                        tab: parsed_tab,
                        card_id,
                    },
                );
            }
        }
        StageRailAction::StepVolume { delta_pct } => {
            handle_ui_event(rc_coord, UiEvent::StepVolume(i16::from(delta_pct)));
        }
        StageRailAction::StepBrightness { delta_pct } => {
            handle_ui_event(rc_coord, UiEvent::StepBrightness(i16::from(delta_pct)));
        }
        StageRailAction::ToggleMute => {
            handle_ui_event(rc_coord, UiEvent::ToggleMute);
        }
        StageRailAction::CyclePerfMode => {
            handle_ui_event(rc_coord, UiEvent::CyclePerfMode);
        }
        StageRailAction::ActivateTrayItem { item_id, x, y } => {
            let (item_is_menu, menu_path) = {
                let mut guard = rc_coord.borrow_mut();
                guard.last_stage_tray_anchor = Some((x, y));
                guard
                    .model
                    .tray_items
                    .iter()
                    .find(|it| it.registered_id == item_id)
                    .map_or((false, None), |it| (it.item_is_menu, it.menu_path.clone()))
            };
            if item_is_menu {
                if let Some(path) = menu_path {
                    handle_ui_event(
                        rc_coord,
                        UiEvent::TrayFetchMenu {
                            registered_id: item_id,
                            menu_path: path,
                            x,
                            y,
                        },
                    );
                } else {
                    handle_ui_event(
                        rc_coord,
                        UiEvent::TrayContextMenu {
                            registered_id: item_id,
                            x,
                            y,
                        },
                    );
                }
            } else {
                handle_ui_event(
                    rc_coord,
                    UiEvent::TrayActivate {
                        registered_id: item_id,
                        x,
                        y,
                    },
                );
            }
        }
        StageRailAction::ContextMenuTrayItem { item_id, x, y } => {
            let menu_path = {
                let mut guard = rc_coord.borrow_mut();
                guard.last_stage_tray_anchor = Some((x, y));
                guard
                    .model
                    .tray_items
                    .iter()
                    .find(|it| it.registered_id == item_id)
                    .and_then(|it| it.menu_path.clone())
            };
            if let Some(path) = menu_path {
                handle_ui_event(
                    rc_coord,
                    UiEvent::TrayFetchMenu {
                        registered_id: item_id,
                        menu_path: path,
                        x,
                        y,
                    },
                );
            } else {
                handle_ui_event(
                    rc_coord,
                    UiEvent::TrayContextMenu {
                        registered_id: item_id,
                        x,
                        y,
                    },
                );
            }
        }
    }
}

