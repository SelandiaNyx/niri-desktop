//! Unit tests for headless `libmpv` lifecycle and bounded entry-path tracking.
//!
//! - **Owns**: Offline unit tests for `mpv_player::{lifecycle, types}`.
//! - **Does NOT own**: Live EGL/GLES swapchain rendering.

use std::collections::HashMap;

use super::types::{MAX_TRACKED_ENTRY_PATHS, track_entry_path};
use super::*;

#[test]
fn headless_libmpv_lifecycle_initializes_and_destroys_cleanly() {
    verify_headless_mpv_lifecycle().expect("headless libmpv lifecycle should succeed");
}

#[test]
fn entry_path_tracking_bounds_map_and_preserves_active_entry() {
    let mut map = HashMap::new();
    let active_id = 1_i64;
    for id in 1..=(MAX_TRACKED_ENTRY_PATHS as i64) {
        track_entry_path(&mut map, id, format!("/wall/{id}.mp4"), Some(active_id));
    }
    assert_eq!(map.len(), MAX_TRACKED_ENTRY_PATHS);

    // Updating an existing entry never evicts another entry.
    track_entry_path(&mut map, 5, "/wall/5-new.mp4".into(), Some(active_id));
    assert_eq!(map.len(), MAX_TRACKED_ENTRY_PATHS);
    assert_eq!(map.get(&2).map(String::as_str), Some("/wall/2.mp4"));

    // Inserting a new entry at cap evicts the smallest NON-active key (`2`), preserving active `1`.
    let next = MAX_TRACKED_ENTRY_PATHS as i64 + 1;
    track_entry_path(&mut map, next, "/wall/next.mp4".into(), Some(active_id));
    assert_eq!(map.len(), MAX_TRACKED_ENTRY_PATHS);
    assert_eq!(map.get(&active_id).map(String::as_str), Some("/wall/1.mp4"));
    assert_eq!(map.get(&2), None);
    assert_eq!(map.get(&next).map(String::as_str), Some("/wall/next.mp4"));
}
