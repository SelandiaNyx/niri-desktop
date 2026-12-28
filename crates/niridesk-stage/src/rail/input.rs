//! Pointer hover, click, right-click, and `110ms`-throttled discrete wheel handler for the Stage rail.
//!
//! # Responsibilities
//! - Maps Wayland `wl_pointer` button presses (`BTN_LEFT`, `BTN_RIGHT`, `BTN_MIDDLE`) and wheel
//!   scroll deltas onto [`StageRailAction`] events dispatched back to `niridesk-shell`.
//! - Enforces the `110ms` workspace scroll throttle and clamped discrete volume wheel steps
//!   (`±5%`) matching `niridesk-shell`'s GTK Spatial Rail ergonomics.
//!
//! # Non-Responsibilities
//! - Does NOT execute D-Bus, PipeWire, or Niri commands directly (strictly delegates back to
//!   `niridesk-shell` via `StageEvent::RailAction`).

use std::time::{Duration, Instant};

use niridesk_protocol::stage::StageRailAction;

use super::layout::{RailHitTarget, RailSceneLayout};

/// Linux evdev button codes delivered via `wl_pointer::Event::Button`.
pub const BTN_LEFT: u32 = 0x110;
pub const BTN_RIGHT: u32 = 0x111;
pub const BTN_MIDDLE: u32 = 0x112;

/// Minimum interval between discrete workspace scroll wheel steps (`110ms`).
const WORKSPACE_WHEEL_THROTTLE: Duration = Duration::from_millis(110);
/// Minimum interval between discrete volume scroll wheel steps (`45ms`).
const VOLUME_WHEEL_THROTTLE: Duration = Duration::from_millis(45);

/// Minimum interval between discrete brightness scroll wheel steps (`55ms`).
const BRIGHTNESS_WHEEL_THROTTLE: Duration = Duration::from_millis(55);

/// Stateful pointer/wheel interaction translator for the Stage optical rail.
#[derive(Debug, Default)]
pub struct RailInputState {
    pub hovered: Option<RailHitTarget>,
    last_ws_wheel: Option<Instant>,
    last_vol_wheel: Option<Instant>,
    last_bright_wheel: Option<Instant>,
}

impl RailInputState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Update hovered target on pointer motion/enter; returns `true` when hover highlight changed
    /// (allowing strict Idle 0 FPS suppression when moving inside the same static hit-box).
    pub fn update_hover(&mut self, scene: &RailSceneLayout, px: f64, py: f64) -> bool {
        let next = scene.hit_target(px, py).cloned();
        if next != self.hovered {
            self.hovered = next;
            true
        } else {
            false
        }
    }

    /// Clear hover on pointer leave; returns `true` if a highlight was active.
    pub fn clear_hover(&mut self) -> bool {
        self.hovered.take().is_some()
    }

    /// Translate a pointer button press at `(px, py)` into a [`StageRailAction`].
    pub fn handle_button_press(
        &self,
        scene: &RailSceneLayout,
        button: u32,
        px: f64,
        py: f64,
    ) -> Option<StageRailAction> {
        let target = scene.hit_target(px, py)?;
        let ix = px.round() as i32;
        let iy = py.round() as i32;
        match (target, button) {
            (RailHitTarget::Launcher, BTN_LEFT) => Some(StageRailAction::OpenLauncher),
            (RailHitTarget::Launcher, BTN_RIGHT) => Some(StageRailAction::OpenStudioAppearance),
            (RailHitTarget::Launcher, BTN_MIDDLE) => Some(StageRailAction::BarToggle),
            (RailHitTarget::Workspace(idx), BTN_LEFT) => {
                Some(StageRailAction::FocusWorkspace { idx: *idx })
            }
            (RailHitTarget::AppWindow(wid), BTN_LEFT) => {
                Some(StageRailAction::FocusWindow { window_id: *wid })
            }
            (RailHitTarget::AppWindow(wid), BTN_MIDDLE | BTN_RIGHT) => {
                Some(StageRailAction::CloseWindow { window_id: *wid })
            }
            (RailHitTarget::Clock, BTN_LEFT) => Some(StageRailAction::ToggleClockDrawer),
            (RailHitTarget::Clock, BTN_RIGHT) => Some(StageRailAction::OpenQuickDeck),
            (RailHitTarget::Recording, BTN_LEFT) => Some(StageRailAction::ToggleRecording),
            (RailHitTarget::CastPill, BTN_LEFT | BTN_RIGHT) => Some(StageRailAction::OpenCastMenu),
            (RailHitTarget::MediaCapsule, BTN_LEFT | BTN_RIGHT) => {
                Some(StageRailAction::ToggleMediaIsland)
            }
            (RailHitTarget::MediaCapsule, BTN_MIDDLE) => Some(StageRailAction::MediaPlayPause),
            (
                RailHitTarget::TelemetryCpu
                | RailHitTarget::TelemetryGpu
                | RailHitTarget::TelemetryMem,
                BTN_LEFT | BTN_RIGHT,
            ) => Some(StageRailAction::OpenStudioCard {
                tab: "performance-gaming".to_string(),
                card_id: "perf-cockpit".to_string(),
            }),
            (RailHitTarget::TelemetryNet, BTN_LEFT | BTN_RIGHT) => {
                Some(StageRailAction::OpenStudioCard {
                    tab: "network-remote".to_string(),
                    card_id: "net-wifi".to_string(),
                })
            }
            (RailHitTarget::TrayItem(item_id), BTN_LEFT) => {
                Some(StageRailAction::ActivateTrayItem {
                    item_id: item_id.clone(),
                    x: ix,
                    y: iy,
                })
            }
            (RailHitTarget::TrayItem(item_id), BTN_RIGHT) => {
                Some(StageRailAction::ContextMenuTrayItem {
                    item_id: item_id.clone(),
                    x: ix,
                    y: iy,
                })
            }
            (RailHitTarget::Volume, BTN_LEFT) => Some(StageRailAction::OpenQuickDeckSection {
                section: "audio".to_string(),
            }),
            (RailHitTarget::Volume, BTN_MIDDLE) => Some(StageRailAction::ToggleMute),
            (RailHitTarget::Volume, BTN_RIGHT) => Some(StageRailAction::OpenStudioCard {
                tab: "audio-capture".to_string(),
                card_id: "audio-mixer".to_string(),
            }),
            (RailHitTarget::Network, BTN_LEFT) => Some(StageRailAction::OpenQuickDeckSection {
                section: "wifi".to_string(),
            }),
            (RailHitTarget::Network, BTN_RIGHT) => Some(StageRailAction::OpenStudioCard {
                tab: "network-remote".to_string(),
                card_id: "net-wifi".to_string(),
            }),
            (RailHitTarget::Bluetooth, BTN_LEFT) => Some(StageRailAction::OpenQuickDeckSection {
                section: "bluetooth".to_string(),
            }),
            (RailHitTarget::Bluetooth, BTN_RIGHT) => Some(StageRailAction::OpenStudioCard {
                tab: "network-remote".to_string(),
                card_id: "net-bluetooth".to_string(),
            }),
            (RailHitTarget::WirelessBattery, BTN_LEFT) => Some(StageRailAction::OpenQuickDeckSection {
                section: "wireless".to_string(),
            }),
            (RailHitTarget::WirelessBattery, BTN_RIGHT) => Some(StageRailAction::OpenStudioCard {
                tab: "performance-gaming".to_string(),
                card_id: "perf-wireless-battery".to_string(),
            }),
            (RailHitTarget::PerfMode, BTN_LEFT) => Some(StageRailAction::CyclePerfMode),
            (RailHitTarget::PerfMode, BTN_RIGHT) => Some(StageRailAction::OpenStudioCard {
                tab: "performance-gaming".to_string(),
                card_id: "perf-scx-silicon".to_string(),
            }),
            (RailHitTarget::Notifications, BTN_LEFT) => Some(StageRailAction::OpenNotifications),
            (RailHitTarget::Notifications, BTN_MIDDLE) => Some(StageRailAction::ToggleDnd),
            (RailHitTarget::Notifications, BTN_RIGHT) => Some(StageRailAction::OpenStudioCard {
                tab: "notifications-keybinds".to_string(),
                card_id: "notif-rules".to_string(),
            }),
            (RailHitTarget::AiDrawer, BTN_LEFT) => Some(StageRailAction::OpenAiDrawer),
            (RailHitTarget::QuickDeck, BTN_LEFT) => Some(StageRailAction::OpenQuickDeck),
            (RailHitTarget::QuickDeck, BTN_RIGHT) => Some(StageRailAction::OpenPowerMenu),
            (RailHitTarget::CustomCapsule(_), BTN_RIGHT) => {
                Some(StageRailAction::OpenStudioCard {
                    tab: "appearance".to_string(),
                    card_id: "appearance-rail-modules".to_string(),
                })
            }
            _ => None,
        }
    }

    /// Translate vertical scroll wheel delta at `(px, py)` into throttled workspace/volume steps.
    pub fn handle_wheel_scroll(
        &mut self,
        scene: &RailSceneLayout,
        delta_y: f64,
        px: f64,
        py: f64,
        now: Instant,
    ) -> Option<StageRailAction> {
        if !delta_y.is_finite() || delta_y.abs() < 0.01 {
            return None;
        }
        let target = scene.hit_target(px, py)?;
        match target {
            RailHitTarget::Workspace(_) | RailHitTarget::Launcher => {
                if self
                    .last_ws_wheel
                    .is_some_and(|prev| now.duration_since(prev) < WORKSPACE_WHEEL_THROTTLE)
                {
                    return None;
                }
                self.last_ws_wheel = Some(now);
                let step = if delta_y > 0.0 { 1 } else { -1 };
                Some(StageRailAction::StepWorkspace { delta: step })
            }
            RailHitTarget::Volume => {
                if self
                    .last_vol_wheel
                    .is_some_and(|prev| now.duration_since(prev) < VOLUME_WHEEL_THROTTLE)
                {
                    return None;
                }
                self.last_vol_wheel = Some(now);
                // Scroll up (negative Wayland axis value) raises volume by +5%.
                let delta_pct = if delta_y < 0.0 { 5 } else { -5 };
                Some(StageRailAction::StepVolume { delta_pct })
            }
            RailHitTarget::QuickDeck => {
                if self
                    .last_bright_wheel
                    .is_some_and(|prev| now.duration_since(prev) < BRIGHTNESS_WHEEL_THROTTLE)
                {
                    return None;
                }
                self.last_bright_wheel = Some(now);
                let delta_pct = if delta_y < 0.0 { 5 } else { -5 };
                Some(StageRailAction::StepBrightness { delta_pct })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use niridesk_design::{ColorMode, EyeCareMode, default_preset};
    use niridesk_protocol::stage::{StageRailState, StageRailTrayItem, StageRailWorkspace};

    use super::*;
    use crate::cli::StageEdge;
    use crate::rail::layout::build_rail_scene_layout;

    #[test]
    fn button_and_throttled_wheel_dispatch_expected_rail_actions() {
        let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let state = StageRailState {
            workspaces: vec![StageRailWorkspace {
                id: 1,
                idx: 3,
                name: None,
                active: true,
                occupied: true,
                column_count: 1,
            }],
            tray_items: vec![StageRailTrayItem {
                item_id: ":1.55/StatusNotifierItem".to_string(),
                label: "Tray".to_string(),
                has_menu: true,
                icon_hash: 0x9999,
            }],
            ..StageRailState::default()
        };
        let scene = build_rail_scene_layout(
            &state,
            &theme,
            StageEdge::Top,
            1920,
            1080,
            4,
            16,
            None,
            0.0,
        );
        let mut input = RailInputState::new();

        // Click workspace 3
        let ws_box = scene
            .hit_boxes
            .iter()
            .find(|b| b.target == RailHitTarget::Workspace(3))
            .expect("ws3 hitbox");
        let cx = f64::from(ws_box.rect.x + ws_box.rect.width / 2);
        let cy = f64::from(ws_box.rect.y + ws_box.rect.height / 2);
        assert_eq!(
            input.handle_button_press(&scene, BTN_LEFT, cx, cy),
            Some(StageRailAction::FocusWorkspace { idx: 3 })
        );

        // Throttled wheel on workspace
        let t0 = Instant::now();
        assert_eq!(
            input.handle_wheel_scroll(&scene, 15.0, cx, cy, t0),
            Some(StageRailAction::StepWorkspace { delta: 1 })
        );
        assert_eq!(
            input.handle_wheel_scroll(&scene, 15.0, cx, cy, t0 + Duration::from_millis(50)),
            None
        );
        assert_eq!(
            input.handle_wheel_scroll(&scene, -15.0, cx, cy, t0 + Duration::from_millis(120)),
            Some(StageRailAction::StepWorkspace { delta: -1 })
        );

        // Right-click tray item triggers ContextMenuTrayItem
        let tray_box = scene
            .hit_boxes
            .iter()
            .find(|b| matches!(b.target, RailHitTarget::TrayItem(_)))
            .expect("tray hitbox");
        let tx = f64::from(tray_box.rect.x + tray_box.rect.width / 2);
        let ty = f64::from(tray_box.rect.y + tray_box.rect.height / 2);
        assert!(matches!(
            input.handle_button_press(&scene, BTN_RIGHT, tx, ty),
            Some(StageRailAction::ContextMenuTrayItem { .. })
        ));
    }

    #[test]
    fn paused_media_capsule_stays_visible_with_progress_bar_and_toggle_hover_actions() {
        let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let state = StageRailState {
            media_present: true,
            media_playing: false,
            media_label: Some("Nightcall".to_string()),
            media_progress_permille: Some(650),
            media_island_open: false,
            ..StageRailState::default()
        };
        let scene = build_rail_scene_layout(
            &state,
            &theme,
            StageEdge::Top,
            1920,
            1080,
            8,
            14,
            None,
            0.0,
        );
        let media_box = scene
            .hit_boxes
            .iter()
            .find(|b| b.target == RailHitTarget::MediaCapsule)
            .expect("paused media capsule must stay visible");
        assert!(
            scene.texts.iter().any(|t| t.text.contains("Nightcall")),
            "collapsed capsule should display track title"
        );
        assert!(
            scene
                .meters
                .iter()
                .any(|m| (m.fill_fraction - 0.65).abs() < 0.01),
            "collapsed capsule should render micro progress bar"
        );

        let mut input = RailInputState::new();
        let mx = f64::from(media_box.rect.x + media_box.rect.width / 2);
        let my = f64::from(media_box.rect.y + media_box.rect.height / 2);
        assert!(input.update_hover(&scene, mx, my));
        assert_eq!(input.hovered, Some(RailHitTarget::MediaCapsule));
        assert_eq!(
            input.handle_button_press(&scene, BTN_LEFT, mx, my),
            Some(StageRailAction::ToggleMediaIsland)
        );
        assert_eq!(
            input.handle_button_press(&scene, BTN_MIDDLE, mx, my),
            Some(StageRailAction::MediaPlayPause)
        );
    }
}
