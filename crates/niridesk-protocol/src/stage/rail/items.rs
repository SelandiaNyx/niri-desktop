//! Compact per-entry descriptor structs embedded inside [`super::StageRailState`].
//!
//! # Responsibilities
//! - Defines serializable wire descriptors for workspaces, running application pills, symbolic UI
//!   icon slots, SNI system tray metadata, and declarative custom status capsules.
//!
//! # Non-Responsibilities
//! - Does NOT carry raw pixel buffers (icons are referenced strictly by `icon_hash`).
//! - Does NOT clamp or sanitize values; see `sanitize.rs`.
//!
//! # Safety & Invariants
//! - Pure serde data structs with `#[serde(default)]` for forward/backward wire compatibility.

use serde::{Deserialize, Serialize};

fn default_one_u8() -> u8 {
    1
}

/// Compact workspace descriptor synced into `niridesk-stage`'s optical rail.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRailWorkspace {
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub idx: u8,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub occupied: bool,
    #[serde(default)]
    pub column_count: u8,
}

/// Compact running application pill descriptor synced into `niridesk-stage`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRailApp {
    #[serde(default)]
    pub window_id: u64,
    #[serde(default)]
    pub app_id: String,
    #[serde(default)]
    pub title: String,
    /// Short 1–2 character monogram or compact fallback label rendered inside the app pill.
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub focused: bool,
    /// Number of live windows grouped under this `app_id` (rendered as `1..=4` indicator pips).
    #[serde(default = "default_one_u8")]
    pub window_count: u8,
    /// Optional content hash for hash-incremental HiDPI app icon lookup.
    #[serde(default)]
    pub icon_hash: Option<u64>,
}

/// Compact symbolic/brand UI icon slot synced into `niridesk-stage` via hash-incremental upload.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRailUiIcon {
    #[serde(default)]
    pub slot: String,
    #[serde(default)]
    pub icon_hash: u64,
}

/// Compact SNI system tray item descriptor synced into `niridesk-stage`.
///
/// Strictly carries metadata + `icon_hash` (never raw pixel arrays) so routine `SyncRailState`
/// frames stay sub-2 KiB; Stage emits `StageEvent::NeedTrayIcon` only on texture cache miss
/// or output scale change.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRailTrayItem {
    #[serde(default)]
    pub item_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub has_menu: bool,
    #[serde(default)]
    pub icon_hash: u64,
}

/// Compact declarative custom status capsule synced into `niridesk-stage`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRailCapsule {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub warn: bool,
}
