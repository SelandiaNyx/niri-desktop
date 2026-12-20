//! Smart wallpaper policies: library filtering, fullscreen/maximized window occlusion detection,
//! PipeWire/gaming smart audio mute decisions, and playlist interval/EOF/shuffle scheduling.
//!
//! - **What this file owns**:
//!   - `WallpaperLibraryFilter` + `filter_wallpaper_items` (keeps local wallpapers visible even when
//!     Steam Workshop rating presets hide mature Workshop content).
//!   - `compute_output_occlusion`: pure Niri workspace/window area detector (`>= 92%` logical area
//!     while Overview is closed).
//!   - `is_wallpaper_sink_input` + `should_auto_mute_wallpaper`: pure PipeWire & `PerfMode::Gaming`
//!     smart-mute logic.
//!   - `PlaylistInterval`, `PlaylistOrder`, `PlaylistTrigger`, and `PlaylistScheduler` (anti-repeat
//!     Xorshift64* shuffle history and curated `playlist.items` rotation).
//! - **Explicitly does NOT own**: Direct process spawning or IPC (`controller.rs`), file I/O
//!   (`state.rs`, `scanner.rs`), or GTK UI widgets (`niridesk-studio`).
//! - **Fault-isolation invariants**: Pure policy evaluators are deterministic and side-effect free,
//!   so occlusion or mute edge cases can be verified in isolation without running Wayland or audio daemons.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_ipc::PerfMode;
use serde::{Deserialize, Serialize};

use crate::audio::SinkInputInfo;
use crate::niri::{NiriLiveState, NiriOutput};

use super::scanner::{WallpaperItem, WallpaperSource};
use super::shuffle_bag::ShuffleDeck;
use super::state::{WallpaperRatingFilter, WallpaperStateFile};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaylistInterval {
    Min5,
    Min15,
    Min30,
    Hour1,
    CustomMinutes(u32),
}

impl PlaylistInterval {
    pub const fn minutes(self) -> u32 {
        match self {
            Self::Min5 => 5,
            Self::Min15 => 15,
            Self::Min30 => 30,
            Self::Hour1 => 60,
            Self::CustomMinutes(m) => {
                if m == 0 {
                    1
                } else {
                    m
                }
            }
        }
    }

    pub const fn duration_ms(self) -> u64 {
        (self.minutes() as u64) * 60_000
    }

    pub const fn from_minutes(minutes: u32) -> Self {
        match minutes {
            5 => Self::Min5,
            15 => Self::Min15,
            30 => Self::Min30,
            60 => Self::Hour1,
            other => Self::CustomMinutes(if other == 0 { 15 } else { other }),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaylistOrder {
    #[default]
    Sequential,
    Shuffle,
}

impl PlaylistOrder {
    pub fn from_legacy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "shuffle" | "random" => Self::Shuffle,
            _ => Self::Sequential,
        }
    }

    pub const fn as_legacy_str(self) -> &'static str {
        match self {
            Self::Sequential => "sequential",
            Self::Shuffle => "random",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaylistTrigger {
    #[default]
    Timer,
    Finished,
}

impl PlaylistTrigger {
    pub fn from_legacy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "finished" | "eof" | "playback_end" | "after_playback" => Self::Finished,
            _ => Self::Timer,
        }
    }

    pub const fn as_legacy_str(self) -> &'static str {
        match self {
            Self::Timer => "timer",
            Self::Finished => "finished",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperLibraryFilter {
    pub kind: Option<super::scanner::WallpaperKind>,
    #[serde(default)]
    pub source: Option<WallpaperSource>,
    pub aspect: Option<super::scanner::AspectCategory>,
    pub favorites_only: bool,
    pub query: String,
}

impl WallpaperLibraryFilter {
    pub fn matches(&self, item: &WallpaperItem, rating_filter: &WallpaperRatingFilter) -> bool {
        if self.favorites_only && !item.favorite {
            return false;
        }
        if let Some(k) = self.kind
            && item.kind != k
        {
            return false;
        }
        if let Some(src) = self.source
            && item.source != src
        {
            return false;
        }
        if let Some(a) = self.aspect
            && item.aspect != a
        {
            return false;
        }

        // Steam Workshop age-rating filters apply strictly to subscribed Workshop items so
        // user-selected local pictures/videos are never hidden by a Workshop rating preset.
        if item.source == WallpaperSource::SteamWorkshop {
            match item.content_rating.to_ascii_lowercase().as_str() {
                "everyone" => {
                    if !rating_filter.everyone {
                        return false;
                    }
                }
                "questionable" => {
                    if !rating_filter.questionable {
                        return false;
                    }
                }
                "mature" | "adult" => {
                    if !rating_filter.mature {
                        return false;
                    }
                }
                _ => {
                    if !rating_filter.unrated {
                        return false;
                    }
                }
            }
        }

        let q = self.query.trim().to_lowercase();
        if q.is_empty() {
            return true;
        }
        item.title.to_lowercase().contains(&q)
            || item
                .workshop_id
                .as_deref()
                .is_some_and(|wid| wid.contains(&q))
            || item.tags.iter().any(|t| t.to_lowercase().contains(&q))
    }
}

pub fn filter_wallpaper_items<'a>(
    items: &'a [WallpaperItem],
    filter: &WallpaperLibraryFilter,
    rating_filter: &WallpaperRatingFilter,
) -> Vec<&'a WallpaperItem> {
    items
        .iter()
        .filter(|item| filter.matches(item, rating_filter))
        .collect()
}

/// Pure occlusion detector: returns `true` when Niri Overview is closed and an active workspace
/// window on `target_output` (or the focused output) covers `>= 92%` of the logical monitor area
/// (fullscreen or maximized `proportion 1.0` window).
pub fn compute_output_occlusion(
    live: &NiriLiveState,
    outputs: &HashMap<String, NiriOutput>,
    target_output: Option<&str>,
) -> bool {
    if live.overview_open || live.workspaces.is_empty() || live.windows.is_empty() {
        return false;
    }

    let resolved_output_name = target_output
        .map(ToOwned::to_owned)
        .or_else(|| live.focused_workspace().and_then(|ws| ws.output.clone()));

    let active_ws = live.workspaces.iter().find(|ws| {
        ws.is_active && (resolved_output_name.is_none() || ws.output == resolved_output_name)
    });
    let Some(ws) = active_ws else {
        return false;
    };

    let logical_dims = ws
        .output
        .as_deref()
        .and_then(|name| outputs.get(name))
        .and_then(|out| out.logical.as_ref())
        .map(|l| (f64::from(l.width), f64::from(l.height)));

    for win in live.windows.values() {
        if win.workspace_id != Some(ws.id) {
            continue;
        }
        let win_w = win
            .layout
            .tile_size
            .first()
            .copied()
            .unwrap_or(0.0)
            .max(f64::from(win.layout.window_size[0]));
        let win_h = win
            .layout
            .tile_size
            .get(1)
            .copied()
            .unwrap_or(0.0)
            .max(f64::from(win.layout.window_size[1]));

        if let Some((out_w, out_h)) = logical_dims
            && out_w > 0.0
            && out_h > 0.0
        {
            // Fullscreen (`100%`) or maximized single-column (`>= 92%` after gaps/rail)
            if win_w >= out_w * 0.92 && win_h >= out_h * 0.90 {
                return true;
            }
        } else if win_w >= 3400.0 && win_h >= 1900.0 {
            return true;
        }
    }

    false
}

/// Identify whether a PipeWire `SinkInputInfo` belongs to the wallpaper renderer itself.
pub fn is_wallpaper_sink_input(stream: &SinkInputInfo, wallpaper_pid: Option<u32>) -> bool {
    if let Some(wp_pid) = wallpaper_pid
        && wp_pid > 0
        && stream.pid == Some(wp_pid)
    {
        return true;
    }
    let app = stream.app_name.to_ascii_lowercase();
    let bin = stream
        .binary_name
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    app.contains("mpvpaper")
        || app.contains("wallpaperengine")
        || app.contains("niridesk-wallpaperd")
        || app.contains("wallpaperd")
        || bin.contains("mpvpaper")
        || bin.contains("linux-wallpaperengine")
        || bin.contains("niridesk-wallpaperd")
}

/// Pure smart-mute decision: returns `true` if wallpaper audio should be muted right now.
pub fn should_auto_mute_wallpaper(
    user_muted: bool,
    engine_auto_mute: bool,
    perf_mode: PerfMode,
    gaming_mute_wallpaper: bool,
    sink_inputs: &[SinkInputInfo],
    wallpaper_pid: Option<u32>,
) -> bool {
    if user_muted {
        return true;
    }
    if perf_mode == PerfMode::Gaming && gaming_mute_wallpaper {
        return true;
    }
    if engine_auto_mute {
        let other_playing = sink_inputs.iter().any(|s| {
            !s.corked && !s.muted && !is_wallpaper_sink_input(s, wallpaper_pid)
        });
        if other_playing {
            return true;
        }
    }
    false
}

/// Pure stateful playlist selector & timer coordinator isolated from process/IPC state.
pub(crate) struct PlaylistScheduler {
    pub(crate) cursor: usize,
    pub(crate) last_step_ms: u64,
    pub(crate) rng_state: u64,
    pub(crate) recent_history: VecDeque<String>,
    pub(crate) shuffle_deck: ShuffleDeck,
}

impl PlaylistScheduler {
    pub(crate) fn new() -> Self {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0x9e37_79b9_7f4a_7c15, |d| d.as_nanos() as u64)
            | 1;
        Self {
            cursor: 0,
            last_step_ms: 0,
            rng_state: seed,
            recent_history: VecDeque::with_capacity(8),
            shuffle_deck: ShuffleDeck::new(seed ^ 0xA5A5_5A5A_C3C3_3C3C),
        }
    }

    pub(crate) fn note_step(&mut self, now_ms: u64) {
        self.last_step_ms = now_ms;
    }

    /// Select the next wallpaper according to `PlaylistOrder` (`Sequential` or `Shuffle`) and `filter`.
    pub(crate) fn select_next_wallpaper<'a>(
        &mut self,
        state: &WallpaperStateFile,
        library: &'a [WallpaperItem],
        filter: &WallpaperLibraryFilter,
    ) -> Option<&'a WallpaperItem> {
        let filtered = filter_wallpaper_items(library, filter, &state.rating_filter);
        let candidates = if state.playlist.items.is_empty() {
            filtered
        } else {
            let mut curated = Vec::with_capacity(state.playlist.items.len());
            let mut seen_keys = HashSet::with_capacity(state.playlist.items.len());
            for entry in &state.playlist.items {
                if let Some(item) = filtered.iter().copied().find(|c| {
                    c.canonical_key == entry.path || c.media_path.to_string_lossy() == entry.path
                }) && seen_keys.insert(item.canonical_key.as_str())
                {
                    curated.push(item);
                }
            }
            if curated.is_empty() {
                filtered
            } else {
                curated
            }
        };
        if candidates.is_empty() {
            return None;
        }
        if candidates.len() == 1 {
            self.cursor = 0;
            return Some(candidates[0]);
        }

        let current_path = state
            .selection
            .as_ref()
            .map(|s| s.path.as_str())
            .unwrap_or("");

        let order = PlaylistOrder::from_legacy(&state.playlist.order);
        let next_idx = match order {
            PlaylistOrder::Sequential => {
                if let Some(cur_pos) = candidates.iter().position(|c| {
                    c.canonical_key == current_path
                        || c.media_path.to_string_lossy() == current_path
                }) {
                    (cur_pos + 1) % candidates.len()
                } else {
                    let idx = self.cursor % candidates.len();
                    self.cursor = (idx + 1) % candidates.len();
                    idx
                }
            }
            PlaylistOrder::Shuffle => {
                if state.playlist.anti_repeat {
                    let candidate_keys: Vec<String> = candidates
                        .iter()
                        .map(|c| c.canonical_key.clone())
                        .collect();
                    let cur_key = (!current_path.is_empty()).then_some(current_path);
                    if let Some(picked) = self.shuffle_deck.sync_and_draw(&candidate_keys, cur_key)
                        && let Some(pos) =
                            candidates.iter().position(|c| c.canonical_key == picked)
                    {
                        pos
                    } else {
                        0
                    }
                } else {
                    let cur_pos = candidates.iter().position(|c| {
                        c.canonical_key == current_path
                            || c.media_path.to_string_lossy() == current_path
                    });
                    let mut pool: Vec<usize> = (0..candidates.len())
                        .filter(|&i| Some(i) != cur_pos)
                        .collect();
                    if pool.is_empty() {
                        pool = (0..candidates.len()).collect();
                    }
                    let slot = (self.next_u64() as usize) % pool.len();
                    pool[slot]
                }
            }
        };

        self.cursor = next_idx;
        let chosen = candidates[next_idx];
        let max_hist = (candidates.len() / 2).clamp(1, 8);
        if self.recent_history.back().map(String::as_str) != Some(chosen.canonical_key.as_str()) {
            self.recent_history.push_back(chosen.canonical_key.clone());
        }
        while self.recent_history.len() > max_hist {
            self.recent_history.pop_front();
        }
        Some(chosen)
    }

    pub(crate) fn poll_playlist_due<'a>(
        &mut self,
        state: &WallpaperStateFile,
        effectively_paused: bool,
        playing_video_renderer: bool,
        now_ms: u64,
        library: &'a [WallpaperItem],
        filter: &WallpaperLibraryFilter,
    ) -> Option<&'a WallpaperItem> {
        if !state.playlist.enabled || effectively_paused {
            return None;
        }
        if state.playlist.trigger_mode() == PlaylistTrigger::Finished && playing_video_renderer {
            return None;
        }
        let interval = PlaylistInterval::from_minutes(state.playlist.minutes);
        if self.last_step_ms == 0 {
            self.last_step_ms = now_ms;
            return None;
        }
        if now_ms.saturating_sub(self.last_step_ms) < interval.duration_ms() {
            return None;
        }
        self.last_step_ms = now_ms;
        self.select_next_wallpaper(state, library, filter)
    }

    fn next_u64(&mut self) -> u64 {
        // Xorshift64* PRNG (deterministic, fast, zero external crate needed).
        let mut x = self.rng_state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng_state = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::niri::{NiriLogicalOutput, NiriWindow, NiriWindowLayout, NiriWorkspace};

    use super::super::scanner::{AspectCategory, WallpaperKind, WallpaperResolution};
    use super::super::state::{WallpaperPlaylistConfig, WallpaperSelectionEntry};
    use super::*;

    #[test]
    fn smart_occlusion_and_smart_audio_mute_decisions_are_accurate() {
        let mut outputs = HashMap::new();
        outputs.insert(
            "DP-6".to_string(),
            NiriOutput {
                name: "DP-6".to_string(),
                make: "LG".to_string(),
                model: "4K".to_string(),
                serial: None,
                physical_size: None,
                modes: vec![],
                current_mode: Some(0),
                is_custom_mode: false,
                vrr_supported: true,
                vrr_enabled: true,
                logical: Some(NiriLogicalOutput {
                    x: 0,
                    y: 0,
                    width: 3072,
                    height: 1728,
                    scale: 1.25,
                    transform: "normal".to_string(),
                }),
            },
        );

        let mut live = NiriLiveState {
            connected: true,
            workspaces: vec![NiriWorkspace {
                id: 1,
                idx: 1,
                name: None,
                output: Some("DP-6".to_string()),
                is_urgent: false,
                is_active: true,
                is_focused: true,
                active_window_id: Some(10),
            }],
            ..NiriLiveState::default()
        };

        // Half-width window (1500x1680 on 3072x1728) -> NOT occluded
        live.windows.insert(
            10,
            NiriWindow {
                id: 10,
                title: Some("Terminal".to_string()),
                app_id: Some("Alacritty".to_string()),
                pid: Some(500),
                workspace_id: Some(1),
                is_focused: true,
                is_floating: false,
                is_urgent: false,
                layout: NiriWindowLayout {
                    pos_in_scrolling_layout: Some([1, 1]),
                    tile_size: [1500.0, 1680.0],
                    window_size: [1500, 1680],
                    tile_pos_in_workspace_view: None,
                    window_offset_in_tile: [0.0, 0.0],
                },
                focus_timestamp: None,
            },
        );
        assert!(!compute_output_occlusion(&live, &outputs, Some("DP-6")));

        // Maximized / Fullscreen window (3000x1680 on 3072x1728) -> OCCLUDED!
        live.windows.get_mut(&10).unwrap().layout.tile_size = [3000.0, 1680.0];
        assert!(compute_output_occlusion(&live, &outputs, Some("DP-6")));

        // Opening Niri Overview reveals backdrop -> NOT occluded!
        live.overview_open = true;
        assert!(!compute_output_occlusion(&live, &outputs, Some("DP-6")));

        let wp_stream = SinkInputInfo {
            index: 1,
            sink_index: 0,
            app_name: "mpvpaper".to_string(),
            binary_name: Some("mpvpaper".to_string()),
            media_name: None,
            icon_name: None,
            pid: Some(777),
            volume_percent: 80,
            muted: false,
            corked: false,
        };
        assert!(!should_auto_mute_wallpaper(
            false,
            true,
            PerfMode::Balanced,
            true,
            std::slice::from_ref(&wp_stream),
            Some(777),
        ));

        let browser_stream = SinkInputInfo {
            index: 2,
            sink_index: 0,
            app_name: "Firefox".to_string(),
            binary_name: Some("firefox".to_string()),
            media_name: Some("Video".to_string()),
            icon_name: None,
            pid: Some(888),
            volume_percent: 100,
            muted: false,
            corked: false,
        };
        assert!(should_auto_mute_wallpaper(
            false,
            true,
            PerfMode::Balanced,
            true,
            &[wp_stream.clone(), browser_stream],
            Some(777),
        ));

        assert!(should_auto_mute_wallpaper(
            false,
            true,
            PerfMode::Gaming,
            true,
            &[wp_stream],
            Some(777),
        ));
    }

    #[test]
    fn rating_filter_and_playlist_intervals_and_shuffle_anti_repeat_work() {
        let local_item = WallpaperItem {
            id: "local1".to_string(),
            workshop_id: None,
            title: "My Local BG".to_string(),
            kind: WallpaperKind::Image,
            source: WallpaperSource::Local,
            canonical_key: "/home/u/Pictures/bg.png".to_string(),
            project_dir: None,
            media_path: PathBuf::from("/home/u/Pictures/bg.png"),
            preview_path: Some(PathBuf::from("/home/u/Pictures/bg.png")),
            tags: Vec::new(),
            resolution: WallpaperResolution::Uhd4K,
            dimensions: Some((3840, 2160)),
            aspect: AspectCategory::Standard16x9,
            content_rating: "Everyone".to_string(),
            favorite: false,
            file_size_bytes: 1024,
            modified_unix_secs: 0,
        };
        let mature_only = WallpaperRatingFilter {
            everyone: false,
            questionable: false,
            mature: true,
            unrated: false,
        };
        assert!(WallpaperLibraryFilter::default().matches(&local_item, &mature_only));
        assert!(
            WallpaperLibraryFilter {
                source: Some(WallpaperSource::Local),
                ..Default::default()
            }
            .matches(&local_item, &mature_only)
        );
        assert!(
            !WallpaperLibraryFilter {
                source: Some(WallpaperSource::SteamWorkshop),
                ..Default::default()
            }
            .matches(&local_item, &mature_only)
        );

        assert_eq!(PlaylistInterval::Min5.duration_ms(), 300_000);
        assert_eq!(PlaylistInterval::Min15.duration_ms(), 900_000);
        assert_eq!(PlaylistInterval::Min30.duration_ms(), 1_800_000);
        assert_eq!(PlaylistInterval::Hour1.duration_ms(), 3_600_000);

        assert_eq!(
            PlaylistTrigger::from_legacy("finished"),
            PlaylistTrigger::Finished
        );
        assert_eq!(
            PlaylistTrigger::from_legacy("eof"),
            PlaylistTrigger::Finished
        );
        assert_eq!(PlaylistTrigger::from_legacy("timer"), PlaylistTrigger::Timer);
        assert_eq!(PlaylistTrigger::from_legacy(""), PlaylistTrigger::Timer);
        assert_eq!(PlaylistTrigger::Finished.as_legacy_str(), "finished");
        assert_eq!(PlaylistTrigger::Timer.as_legacy_str(), "timer");

        let mut cfg = WallpaperPlaylistConfig::default();
        assert!(!cfg.is_finite_playback());
        cfg.enabled = true;
        cfg.trigger = "timer".to_string();
        assert!(!cfg.is_finite_playback());
        cfg.trigger = "finished".to_string();
        assert!(cfg.is_finite_playback());

        let items: Vec<WallpaperItem> = (0..6)
            .map(|i| WallpaperItem {
                id: format!("id-{i}"),
                workshop_id: None,
                title: format!("Item {i}"),
                kind: WallpaperKind::Image,
                source: WallpaperSource::Local,
                canonical_key: format!("/tmp/wp-{i}.png"),
                project_dir: None,
                media_path: PathBuf::from(format!("/tmp/wp-{i}.png")),
                preview_path: None,
                tags: Vec::new(),
                resolution: WallpaperResolution::Uhd4K,
                dimensions: Some((3840, 2160)),
                aspect: AspectCategory::Standard16x9,
                content_rating: "Everyone".into(),
                favorite: false,
                file_size_bytes: 100,
                modified_unix_secs: 0,
            })
            .collect();

        let mut state = WallpaperStateFile::default();
        state.playlist.enabled = true;
        state.playlist.order = "shuffle".to_string();
        let mut sched = PlaylistScheduler::new();
        sched.rng_state = 0x1234_5678_9ABC_DEF1;

        let filter = WallpaperLibraryFilter::default();
        let mut drawn: Vec<String> = Vec::with_capacity(20);
        for _ in 0..20 {
            let next = sched
                .select_next_wallpaper(&state, &items, &filter)
                .unwrap();
            state.selection = Some(WallpaperSelectionEntry {
                path: next.canonical_key.clone(),
                mode: "preview".into(),
                fallback: None,
            });
            drawn.push(next.canonical_key.clone());
        }

        for i in 1..drawn.len() {
            assert_ne!(drawn[i], drawn[i - 1], "consecutive repeat at {i}");
            if i >= 2 {
                assert_ne!(drawn[i], drawn[i - 2], "A->B->A repeat at {i}");
            }
        }
    }
}
