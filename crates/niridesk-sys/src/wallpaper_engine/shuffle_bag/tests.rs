//! Unit tests for `wallpaper_engine::shuffle_bag` anti-repeat deck and multi-output rotation.

use std::collections::HashSet;
use std::path::PathBuf;

use super::super::policies::{PlaylistScheduler, WallpaperLibraryFilter};
use super::super::scanner::{
    AspectCategory, WallpaperItem, WallpaperKind, WallpaperResolution, WallpaperSource,
};
use super::super::state::{
    WallpaperFitMode, WallpaperPlaylistConfig, WallpaperPlaylistEntry, WallpaperSelectionEntry,
    WallpaperStateFile,
};
use super::*;

fn mk_keys(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("/wp/item-{i}.png")).collect()
}

fn mk_item(idx: usize, kind: WallpaperKind) -> WallpaperItem {
    let ext = match kind {
        WallpaperKind::Image => "png",
        WallpaperKind::Video => "mp4",
        WallpaperKind::Scene | WallpaperKind::Web => "pkg",
    };
    let path = PathBuf::from(format!("/wp/lib-{idx}.{ext}"));
    WallpaperItem {
        id: format!("id-{idx}"),
        workshop_id: None,
        title: format!("Wallpaper {idx}"),
        kind,
        source: WallpaperSource::Local,
        canonical_key: path.to_string_lossy().into_owned(),
        project_dir: None,
        media_path: path.clone(),
        preview_path: Some(PathBuf::from(format!("/wp/preview-{idx}.png"))),
        tags: Vec::new(),
        resolution: WallpaperResolution::Uhd4K,
        dimensions: Some((3840, 2160)),
        aspect: AspectCategory::Standard16x9,
        content_rating: "Everyone".to_string(),
        favorite: false,
        file_size_bytes: 1024,
        modified_unix_secs: 0,
    }
}

#[test]
fn empty_pool_returns_none_gracefully() {
    let mut deck = ShuffleDeck::new(42);
    assert_eq!(deck.sync_and_draw(&[], None), None);
    assert_eq!(deck.remaining_count(), 0);
    assert_eq!(deck.last_drawn(), None);
    assert_eq!(pick_next_anti_repeat(&[], None, &[], 42), None);
}

#[test]
fn single_item_pool_always_returns_sole_entry() {
    let pool = mk_keys(1);
    let mut deck = ShuffleDeck::new(7);
    for _ in 0..10 {
        let pick = deck.sync_and_draw(&pool, Some(&pool[0]));
        assert_eq!(pick.as_deref(), Some(pool[0].as_str()));
    }
    assert_eq!(
        pick_next_anti_repeat(&pool, Some(&pool[0]), &pool, 7).as_deref(),
        Some(pool[0].as_str())
    );
}

#[test]
fn two_item_pool_has_zero_consecutive_repeats_over_100_picks() {
    let pool = mk_keys(2);
    let mut deck = ShuffleDeck::new(0xABCD_1234_5678_9EF1);
    let mut prev: Option<String> = None;
    for step in 0..100 {
        let pick = deck
            .sync_and_draw(&pool, prev.as_deref())
            .expect("2-item pool must always produce a pick");
        if let Some(ref p) = prev {
            assert_ne!(&pick, p, "consecutive repeat on 2-item pool at step {step}");
        }
        prev = Some(pick);
    }
}

#[test]
fn seven_item_pool_has_zero_consecutive_repeats_over_100_picks() {
    let pool = mk_keys(7);
    let mut deck = ShuffleDeck::new(0xDEAD_BEEF_CAFE_0001);
    let mut prev: Option<String> = None;
    for step in 0..100 {
        let pick = deck.sync_and_draw(&pool, prev.as_deref()).unwrap();
        if let Some(ref p) = prev {
            assert_ne!(&pick, p, "consecutive repeat at step {step}");
        }
        prev = Some(pick);
    }
}

#[test]
fn full_cycle_coverage_before_reshuffle_across_10_cycles() {
    let pool = mk_keys(6);
    let mut deck = ShuffleDeck::new(0x1337_C0DE_9999_0001);
    let mut last_overall: Option<String> = None;

    for cycle in 0..10 {
        let mut seen = HashSet::with_capacity(pool.len());
        for pos in 0..pool.len() {
            let pick = deck.sync_and_draw(&pool, None).unwrap();
            if let Some(ref prev) = last_overall {
                assert_ne!(
                    &pick, prev,
                    "boundary repeat at cycle {cycle}, pos {pos}"
                );
            }
            assert!(
                seen.insert(pick.clone()),
                "duplicate {pick} within cycle {cycle} before full coverage"
            );
            last_overall = Some(pick);
        }
        assert_eq!(seen.len(), pool.len());
        assert_eq!(deck.remaining_count(), 0);
    }
}

#[test]
fn draw_distinct_batch_guarantees_strict_uniqueness_mid_cycle() {
    let pool = mk_keys(3);
    for seed in [1_u64, 42, 0xCAFE_BABE_1234_5678, 0x9999_8888_7777_6666, 2026] {
        let mut deck = ShuffleDeck::new(seed);
        // Advance 2 items so only 1 card remains before rollover.
        let _ = deck.sync_and_draw(&pool, None).unwrap();
        let _ = deck.sync_and_draw(&pool, None).unwrap();
        assert_eq!(deck.remaining_count(), 1);

        let batch = deck.draw_distinct_batch(&pool, 3, None);
        assert_eq!(batch.len(), 3, "seed={seed} must emit 3 items");
        let unique: HashSet<&str> = batch.iter().map(String::as_str).collect();
        assert_eq!(
            unique.len(),
            3,
            "seed={seed} produced duplicate mid-cycle batch: {batch:?}"
        );
    }
}

#[test]
fn pool_mutation_mid_cycle_drops_removed_and_avoids_repeat() {
    let pool_a = mk_keys(4);
    let mut deck = ShuffleDeck::new(999);
    let first = deck.sync_and_draw(&pool_a, None).unwrap();

    // Replace with a shrunk 2-item pool containing the just-drawn key plus one new key.
    let new_key = "/wp/fresh.png".to_string();
    let pool_b = vec![first.clone(), new_key.clone()];
    let second = deck.sync_and_draw(&pool_b, Some(&first)).unwrap();
    assert_eq!(second, new_key, "must never emit stale or repeated key");

    // Now expand again; removed entries must never appear.
    let valid_set: HashSet<&str> = pool_b.iter().map(String::as_str).collect();
    for _ in 0..10 {
        let pick = deck.sync_and_draw(&pool_b, None).unwrap();
        assert!(valid_set.contains(pick.as_str()));
    }
}

#[test]
fn duplicate_candidates_are_deduplicated_before_cycle_accounting() {
    let dup_pool = vec![
        "/wp/a.png".to_string(),
        "/wp/a.png".to_string(),
        "/wp/b.png".to_string(),
        "   ".to_string(),
        "/wp/b.png".to_string(),
        "/wp/c.png".to_string(),
    ];
    let mut deck = ShuffleDeck::new(2026);
    let mut seen = HashSet::new();
    for _ in 0..3 {
        assert!(seen.insert(deck.sync_and_draw(&dup_pool, None).unwrap()));
    }
    assert_eq!(seen.len(), 3);
}

#[test]
fn stateless_pick_next_anti_repeat_is_deterministic_and_respects_history() {
    let pool = mk_keys(4);
    let history = vec![pool[0].clone(), pool[1].clone(), pool[2].clone()];
    let pick_a = pick_next_anti_repeat(&pool, Some(&pool[2]), &history, 555);
    let pick_b = pick_next_anti_repeat(&pool, Some(&pool[2]), &history, 555);
    assert_eq!(pick_a, pick_b);
    assert_eq!(pick_a.as_deref(), Some(pool[3].as_str()));

    // Even when history contains all 4 items, it must still avoid `current`.
    let full_history = pool.clone();
    let next = pick_next_anti_repeat(&pool, Some(&pool[3]), &full_history, 777).unwrap();
    assert_ne!(next, pool[3]);
}

#[test]
fn sync_active_wallpaper_clears_pins_but_preserves_fit_overrides() {
    let mut state = WallpaperStateFile {
        selection: Some(WallpaperSelectionEntry {
            path: "/wp/global.png".into(),
            mode: "preview".into(),
            fallback: None,
        }),
        ..Default::default()
    };
    state.set_output_wallpaper(
        "eDP-1",
        Some(WallpaperSelectionEntry {
            path: "/wp/pin1.png".into(),
            mode: "preview".into(),
            fallback: None,
        }),
    );
    state.set_output_fit_mode("eDP-1", Some(WallpaperFitMode::Contain));
    state.set_output_wallpaper(
        "DP-2",
        Some(WallpaperSelectionEntry {
            path: "/wp/pin2.mp4".into(),
            mode: "live".into(),
            fallback: None,
        }),
    );

    let outputs = vec![
        "eDP-1".to_string(),
        "DP-2".to_string(),
        "eDP-1".to_string(),
        "".to_string(),
    ];
    let cleared = sync_active_wallpaper_to_all_outputs(&mut state, &outputs);
    assert_eq!(cleared, 2);
    assert_eq!(
        state
            .effective_selection_for_output(Some("eDP-1"))
            .map(|s| s.path.as_str()),
        Some("/wp/global.png")
    );
    // Fit mode override on eDP-1 stays intact!
    assert_eq!(
        state
            .output_override("eDP-1")
            .and_then(|o| o.parsed_fit_mode()),
        Some(WallpaperFitMode::Contain)
    );
    // Empty entry for DP-2 is pruned cleanly.
    assert!(state.output_override("DP-2").is_none());
}

#[test]
fn assign_distinct_shuffle_per_output_assigns_unique_wallpapers_and_handles_small_pools() {
    let items = vec![
        mk_item(0, WallpaperKind::Image),
        mk_item(1, WallpaperKind::Video),
        mk_item(2, WallpaperKind::Image),
        mk_item(3, WallpaperKind::Video),
    ];
    let outputs = vec![
        "HDMI-A-1".to_string(),
        "DP-1".to_string(),
        "eDP-1".to_string(),
    ];
    let mut state = WallpaperStateFile::default();
    let assigned = assign_distinct_shuffle_per_output(&mut state, &outputs, &items, 12345);
    assert_eq!(assigned.len(), 3);

    let unique_picks: HashSet<&str> = assigned.iter().map(|(_, k)| k.as_str()).collect();
    assert_eq!(
        unique_picks.len(),
        3,
        "all 3 displays must receive strictly distinct wallpapers"
    );
    for (out, key) in &assigned {
        assert_eq!(
            state
                .output_override(out)
                .and_then(|o| o.selection.as_ref())
                .map(|s| s.path.as_str()),
            Some(key.as_str())
        );
    }

    // Small pool (2 items for 3 outputs) still succeeds without panicking or duplicates back-to-back.
    let small = vec![
        mk_item(0, WallpaperKind::Image),
        mk_item(1, WallpaperKind::Video),
    ];
    let wrapped = assign_distinct_shuffle_per_output(&mut state, &outputs, &small, 67890);
    assert_eq!(wrapped.len(), 3);
    assert_ne!(wrapped[0].1, wrapped[1].1);
    assert_ne!(wrapped[1].1, wrapped[2].1);

    // Empty outputs or empty items cleanly return empty.
    assert!(assign_distinct_shuffle_per_output(&mut state, &[], &items, 1).is_empty());
    assert!(assign_distinct_shuffle_per_output(&mut state, &outputs, &[], 1).is_empty());
}

#[test]
fn wallpaper_json_playlist_serde_is_backward_compatible() {
    let legacy = r#"{"enabled":true,"trigger":"timer","minutes":15,"order":"random","items":[{"path":"/wp/a.png","mode":"preview"}]}"#;
    let parsed: WallpaperPlaylistConfig = serde_json::from_str(legacy).unwrap();
    assert!(parsed.anti_repeat, "legacy config defaults to anti_repeat=true");
    assert!(parsed.recent_history.is_empty());

    // When recent_history is empty, skip_serializing_if keeps JSON compact.
    let serialized_compact = serde_json::to_string(&parsed).unwrap();
    assert!(!serialized_compact.contains("recent_history"));

    // Populated history round-trips and respects bounding/deduplication.
    let mut with_hist = parsed;
    with_hist.push_recent_history("/wp/a.png", 3);
    with_hist.push_recent_history("/wp/a.png", 3); // consecutive dup ignored
    with_hist.push_recent_history("/wp/b.png", 3);
    with_hist.push_recent_history("/wp/c.png", 3);
    with_hist.push_recent_history("/wp/d.png", 3);
    assert_eq!(
        with_hist.recent_history,
        vec!["/wp/b.png", "/wp/c.png", "/wp/d.png"]
    );

    let rt: WallpaperPlaylistConfig =
        serde_json::from_str(&serde_json::to_string(&with_hist).unwrap()).unwrap();
    assert_eq!(rt.recent_history, with_hist.recent_history);
    assert!(rt.anti_repeat);
}

#[test]
fn scheduler_uses_shuffle_deck_for_full_cycle_anti_repeat() {
    let items: Vec<WallpaperItem> = (0..5).map(|i| mk_item(i, WallpaperKind::Image)).collect();
    let mut state = WallpaperStateFile::default();
    state.playlist.enabled = true;
    state.playlist.order = "shuffle".to_string();
    state.playlist.anti_repeat = true;
    state.playlist.items = items
        .iter()
        .map(|it| WallpaperPlaylistEntry {
            path: it.canonical_key.clone(),
            mode: "preview".into(),
        })
        .collect();

    let mut sched = PlaylistScheduler::new();
    sched.shuffle_deck = ShuffleDeck::new(0x5EED_0000_0000_0001);
    let filter = WallpaperLibraryFilter::default();

    let mut prev: Option<String> = None;
    for cycle in 0..4 {
        let mut seen = HashSet::new();
        for _ in 0..items.len() {
            let next = sched.select_next_wallpaper(&state, &items, &filter).unwrap();
            if let Some(ref p) = prev {
                assert_ne!(&next.canonical_key, p, "repeat in cycle {cycle}");
            }
            assert!(
                seen.insert(next.canonical_key.clone()),
                "item repeated before full cycle finished in cycle {cycle}"
            );
            state.selection = Some(selection_entry_for_item(next));
            prev = Some(next.canonical_key.clone());
        }
        assert_eq!(seen.len(), items.len());
    }
}
