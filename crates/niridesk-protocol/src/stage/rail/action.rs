//! Interactive rail action events emitted from `niridesk-stage` back to `niridesk-shell`.
//!
//! # Responsibilities
//! - Defines [`StageRailAction`], tagged with `#[serde(tag = "action", rename_all = "snake_case")]`.
//!
//! # Non-Responsibilities
//! - Does NOT execute actions, call D-Bus, or touch compositor state.
//!
//! # Safety & Invariants
//! - Pure serde enum; payload strings (`section`, `tab`, `card_id`, `item_id`, `target`) must be
//!   validated by the receiving shell handler before dispatch.

use serde::{Deserialize, Serialize};

/// Interactive rail event forwarded from `niridesk-stage` back to `niridesk-shell` for execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum StageRailAction {
    OpenLauncher,
    OpenStudioAppearance,
    BarToggle,
    FocusWorkspace {
        idx: u8,
    },
    StepWorkspace {
        delta: i8,
    },
    FocusWindow {
        window_id: u64,
    },
    CloseWindow {
        window_id: u64,
    },
    ToggleClockDrawer,
    ToggleRecording,
    OpenCastMenu,
    ToggleOverview,
    MediaPlayPause,
    ToggleMediaIsland,
    HoverMediaIsland {
        entered: bool,
    },
    OpenQuickDeck,
    OpenQuickDeckSection {
        section: String,
    },
    OpenNotifications,
    ToggleDnd,
    OpenAiDrawer,
    OpenPowerMenu,
    OpenStudioCard {
        tab: String,
        card_id: String,
    },
    StepVolume {
        delta_pct: i8,
    },
    StepBrightness {
        delta_pct: i8,
    },
    ToggleMute,
    CyclePerfMode,
    HoverTargetChanged {
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        anchor_x: i32,
        #[serde(default)]
        anchor_y: i32,
    },
    ActivateTrayItem {
        item_id: String,
        x: i32,
        y: i32,
    },
    ContextMenuTrayItem {
        item_id: String,
        x: i32,
        y: i32,
    },
}
