//! Bounded hash-incremental HiDPI RGBA8 icon texture cache for SNI system tray & running apps.
//!
//! # Responsibilities
//! - Maintains up to [`MAX_ICON_CACHE_SLOTS`] (`16`) RGBA8 icon bitmaps indexed by `icon_hash: u64`
//!   at the active output's physical pixel size (`target_px` computed from `scale_120`).
//! - Emits [`PendingIconRequest`] strictly on cache miss or fractional DPI scale change, tracking
//!   in-flight hashes so identical icons are never requested redundantly over IPC.
//! - Queues newly uploaded icons (`insert_uploaded`) so `gpu_pipeline.rs` uploads them to GLES
//!   textures only once on arrival.
//!
//! # Non-Responsibilities
//! - Does NOT call OpenGL directly or inspect Freedesktop icon themes (pixel encoding happens on
//!   the `niridesk-shell` side only upon cache miss).
//!
//! # Safety & Invariants
//! - Strictly rejects uploads outside `1..=MAX_STAGE_TRAY_ICON_PX` or mismatched byte length.
//! - Maximum resident CPU/GPU icon memory is bounded at `16 × 64 × 64 × 4 = 256 KiB` worst case
//!   (typically `8 × 24 × 24 × 4 ≈ 18 KiB` at 1.25× scale).

use std::collections::{HashMap, HashSet};

use niridesk_protocol::stage::{
    MAX_STAGE_ICON_PIXELS, MAX_STAGE_TRAY_ICON_PX, StageRailState, StageRailTrayItem,
};

/// Hard cap on cached RGBA8 tray/app/symbolic icon slots (LRU eviction above this bound).
/// At 48 slots × 26×26×4 ≈ 130 KiB GPU texture memory, covers all symbolic UI icons, running app
/// icons, and up to 8 SNI tray icons simultaneously with zero steady-state IPC transfers.
pub const MAX_ICON_CACHE_SLOTS: usize = 48;

/// Logical icon edge size in the optical rail tray capsule.
pub const LOGICAL_TRAY_ICON_PX: f32 = 20.0;

/// Compute crisp physical pixel target size for tray icons given `wp_fractional_scale_v1` `scale_120`.
///
/// Examples:
/// - `1.00×` (`120`) -> `20 px`
/// - `1.25×` (`150`) -> `26 px`
/// - `1.50×` (`180`) -> `30 px`
/// - `2.00×` (`240`) -> `40 px`
pub fn target_icon_phys_px(scale_120: u32) -> u16 {
    let scale = f32::from(scale_120.clamp(60, 480) as u16) / 120.0;
    let raw = (LOGICAL_TRAY_ICON_PX * scale).ceil() as u16;
    // Round up to even pixel count for crisp centering inside logical slots.
    let even = if raw % 2 == 1 { raw + 1 } else { raw };
    even.clamp(20, MAX_STAGE_TRAY_ICON_PX)
}

/// Cached RGBA8 icon pixel payload awaiting or mirrored in a GLES texture slot.
#[derive(Debug, Clone)]
pub struct CachedIconEntry {
    pub icon_hash: u64,
    pub width: u16,
    pub height: u16,
    pub target_px: u16,
    pub rgba: Vec<u8>,
    pub gpu_dirty: bool,
    last_used: u64,
}

/// Cache-miss fetch descriptor converted into `StageEvent::NeedTrayIcon`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingIconRequest {
    pub item_id: String,
    pub icon_hash: u64,
    pub target_px: u16,
}

/// Bounded LRU icon cache driving hash-incremental HiDPI tray icon synchronization.
#[derive(Debug)]
pub struct TrayIconCache {
    target_px: u16,
    entries: HashMap<u64, CachedIconEntry>,
    in_flight: HashSet<u64>,
    clock: u64,
}

impl TrayIconCache {
    pub fn new(scale_120: u32) -> Self {
        Self {
            target_px: target_icon_phys_px(scale_120),
            entries: HashMap::with_capacity(MAX_ICON_CACHE_SLOTS),
            in_flight: HashSet::new(),
            clock: 0,
        }
    }

    pub fn target_px(&self) -> u16 {
        self.target_px
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Update output scale; invalidates cached icons if physical pixel size changed so icons stay
    /// razor sharp on HiDPI displays.
    pub fn set_scale_120(&mut self, scale_120: u32) -> bool {
        let next_px = target_icon_phys_px(scale_120);
        if next_px != self.target_px {
            self.target_px = next_px;
            self.entries.clear();
            self.in_flight.clear();
            return true;
        }
        false
    }

    /// Determine which visible tray icons are missing from the HiDPI cache (and not already in-flight).
    pub fn collect_missing(&mut self, items: &[StageRailTrayItem]) -> Vec<PendingIconRequest> {
        let mut missing = Vec::new();
        for item in items {
            self.enqueue_if_missing(&item.item_id, item.icon_hash, &mut missing);
        }
        missing
    }

    /// Determine ALL visible icons missing from the HiDPI cache across themed symbolic/brand UI
    /// icons (`"ui:<slot>"`), running application icons (`"app:<app_id>"`), and SNI tray items.
    pub fn collect_missing_all(&mut self, state: &StageRailState) -> Vec<PendingIconRequest> {
        let mut missing = Vec::new();
        for ui in &state.ui_icons {
            if !ui.slot.is_empty() && ui.icon_hash != 0 {
                let id = format!("ui:{}", ui.slot);
                self.enqueue_if_missing(&id, ui.icon_hash, &mut missing);
            }
        }
        for app in &state.apps {
            if let Some(hash) = app.icon_hash.filter(|&h| h != 0) {
                let id = if !app.app_id.is_empty() {
                    format!("app:{}", app.app_id)
                } else {
                    format!("app:win-{}", app.window_id)
                };
                self.enqueue_if_missing(&id, hash, &mut missing);
            }
        }
        for item in &state.tray_items {
            self.enqueue_if_missing(&item.item_id, item.icon_hash, &mut missing);
        }
        missing
    }

    fn enqueue_if_missing(
        &mut self,
        item_id: &str,
        icon_hash: u64,
        missing: &mut Vec<PendingIconRequest>,
    ) {
        if icon_hash == 0 {
            return;
        }
        if let Some(entry) = self.entries.get_mut(&icon_hash)
            && entry.target_px == self.target_px
        {
            self.clock = self.clock.saturating_add(1);
            entry.last_used = self.clock;
            return;
        }
        if self.in_flight.insert(icon_hash) {
            missing.push(PendingIconRequest {
                item_id: item_id.to_string(),
                icon_hash,
                target_px: self.target_px,
            });
        }
    }

    /// Insert validated RGBA8 pixels received via `StageRequest::UploadTrayIcon`.
    pub fn insert_uploaded(
        &mut self,
        icon_hash: u64,
        width: u16,
        height: u16,
        rgba: Vec<u8>,
    ) -> Result<(), String> {
        if icon_hash == 0 {
            return Err("icon_hash cannot be 0".to_string());
        }
        if width == 0
            || height == 0
            || width > MAX_STAGE_TRAY_ICON_PX
            || height > MAX_STAGE_TRAY_ICON_PX
        {
            return Err(format!(
                "icon dimensions {width}x{height} out of bounds (1..={MAX_STAGE_TRAY_ICON_PX})"
            ));
        }
        let pixel_count = usize::from(width) * usize::from(height);
        if pixel_count > MAX_STAGE_ICON_PIXELS {
            return Err(format!(
                "icon pixel area {width}x{height}={pixel_count} exceeds max {MAX_STAGE_ICON_PIXELS}"
            ));
        }
        let expected = pixel_count * 4;
        if rgba.len() != expected {
            return Err(format!(
                "icon RGBA length {} != expected {expected}",
                rgba.len()
            ));
        }

        self.in_flight.remove(&icon_hash);
        if !self.entries.contains_key(&icon_hash)
            && self.entries.len() >= MAX_ICON_CACHE_SLOTS
            && let Some((&oldest_hash, _)) =
                self.entries.iter().min_by_key(|(_, entry)| entry.last_used)
        {
            self.entries.remove(&oldest_hash);
        }
        self.clock = self.clock.saturating_add(1);
        self.entries.insert(
            icon_hash,
            CachedIconEntry {
                icon_hash,
                width,
                height,
                target_px: self.target_px,
                rgba,
                gpu_dirty: true,
                last_used: self.clock,
            },
        );
        Ok(())
    }

    /// Borrow a cached icon entry if present.
    pub fn get(&self, icon_hash: u64) -> Option<&CachedIconEntry> {
        self.entries.get(&icon_hash)
    }

    /// Drain icons whose GPU textures need creation or refresh.
    pub fn drain_gpu_dirty(&mut self) -> Vec<(u64, u16, u16, Vec<u8>)> {
        let mut dirty = Vec::new();
        for entry in self.entries.values_mut() {
            if entry.gpu_dirty {
                entry.gpu_dirty = false;
                dirty.push((entry.icon_hash, entry.width, entry.height, entry.rgba.clone()));
            }
        }
        dirty
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icon_cache_requests_once_per_hash_and_reinvalidates_on_hidpi_scale_change() {
        let mut cache = TrayIconCache::new(150); // 1.25x -> 26px
        assert_eq!(cache.target_px(), 26);

        let items = vec![
            StageRailTrayItem {
                item_id: ":1.1/StatusNotifierItem".to_string(),
                label: "Fcitx".to_string(),
                has_menu: true,
                icon_hash: 0x1111,
            },
            StageRailTrayItem {
                item_id: ":1.2/StatusNotifierItem".to_string(),
                label: "Steam".to_string(),
                has_menu: true,
                icon_hash: 0x2222,
            },
        ];

        // First diff requests both hashes at 26px.
        let req1 = cache.collect_missing(&items);
        assert_eq!(req1.len(), 2);
        assert_eq!(req1[0].target_px, 26);

        // Second diff before upload must NOT spam duplicate requests.
        assert!(cache.collect_missing(&items).is_empty());

        // Upload hash 0x1111 -> marked gpu_dirty and cached.
        let px = vec![200_u8; 26 * 26 * 4];
        cache.insert_uploaded(0x1111, 26, 26, px).unwrap();
        assert!(cache.get(0x1111).is_some());
        assert_eq!(cache.drain_gpu_dirty().len(), 1);
        assert!(cache.drain_gpu_dirty().is_empty());

        // Output scale jumps to 2.0x -> target_px becomes 40px and cache invalidates cleanly.
        assert!(cache.set_scale_120(240));
        assert_eq!(cache.target_px(), 40);
        assert!(cache.is_empty());
        let req2 = cache.collect_missing(&items);
        assert_eq!(req2.len(), 2);
        assert_eq!(req2[0].target_px, 40);
    }

    #[test]
    fn tray_icon_cache_evicts_lru_above_slot_cap() {
        let mut cache = TrayIconCache::new(120);
        for h in 1..=(MAX_ICON_CACHE_SLOTS as u64 + 6) {
            cache
                .insert_uploaded(h, 4, 4, vec![255; 4 * 4 * 4])
                .expect("insert slot");
        }
        assert_eq!(cache.len(), MAX_ICON_CACHE_SLOTS);
        assert!(cache.get(1).is_none());
        assert!(cache.get(20).is_some());
    }
}
