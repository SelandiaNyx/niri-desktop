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

// Canonical Unicode test sets matching `niridesk_sys::text_sanitize`.
const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

const ALL_18_NON_ASCII_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

fn all_65_controls() -> Vec<char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect()
}

#[test]
fn unicode_ws_filtered_and_bidi_controls_flagged_in_candidates() {
    let controls = all_65_controls();
    assert_eq!(controls.len(), 65);
    assert_eq!(ALL_17_BIDI.len(), 17);
    assert_eq!(ALL_18_NON_ASCII_WS.len(), 18);

    // All 18 non-control non-ASCII Unicode whitespace chars are trimmed to empty and dropped.
    let ws_only: Vec<String> = ALL_18_NON_ASCII_WS.iter().map(|c| c.to_string()).collect();
    let mut deck = ShuffleDeck::new(11);
    assert_eq!(deck.sync_and_draw(&ws_only, None), None);
    assert_eq!(pick_next_anti_repeat(&ws_only, None, &ws_only, 11), None);

    // Control whitespace chars (`\t`, `\n`, VT, FF, `\r`, NEL) are also dropped by `trim()`.
    let ctrl_ws: Vec<String> = ['\t', '\n', '\u{000B}', '\u{000C}', '\r', '\u{0085}']
        .into_iter()
        .map(|c| c.to_string())
        .collect();
    assert_eq!(deck.sync_and_draw(&ctrl_ws, None), None);
    assert_eq!(pick_next_anti_repeat(&ctrl_ws, None, &[], 11), None);

    // All 17 Bidi/invisible format chars and all 65 C0/DEL/C1 controls are rejected both as
    // standalone keys and inside `with_last_drawn` / `pick_next_anti_repeat`.
    for ch in ALL_17_BIDI {
        let solo = vec![ch.to_string()];
        assert_eq!(deck.sync_and_draw(&solo, None), None, "bidi {ch:?}");
        assert_eq!(pick_next_anti_repeat(&solo, None, &[], 1), None, "stateless bidi {ch:?}");
        assert_eq!(
            ShuffleDeck::with_last_drawn(1, Some(ch.to_string())).last_drawn(),
            None,
            "with_last_drawn bidi {ch:?}"
        );
    }
    for ch in controls {
        let solo = vec![ch.to_string()];
        assert_eq!(deck.sync_and_draw(&solo, None), None, "ctrl {ch:?}");
        assert_eq!(pick_next_anti_repeat(&solo, None, &[], 1), None, "stateless ctrl {ch:?}");
        assert_eq!(
            ShuffleDeck::with_last_drawn(1, Some(ch.to_string())).last_drawn(),
            None,
            "with_last_drawn ctrl {ch:?}"
        );
    }

    // Embedded Bidi/controls are rejected, while non-control Unicode WS survives and padded
    // duplicates are trimmed and deduplicated cleanly.
    let mixed = vec![
        "/wp/\u{202E}rtl.png".to_string(),
        "/wp/\x07bel.png".to_string(),
        " \u{3000}/wp/ok.png\t ".to_string(),
        "/wp/ok.png".to_string(),
        "/wp/\u{3000}cjk.png".to_string(),
    ];
    let mut mixed_deck = ShuffleDeck::new(0x51);
    let seen: HashSet<String> = (0..2)
        .map(|_| mixed_deck.sync_and_draw(&mixed, None).unwrap())
        .collect();
    assert_eq!(
        seen,
        HashSet::from(["/wp/ok.png".to_string(), "/wp/\u{3000}cjk.png".to_string()])
    );
    assert_eq!(
        ShuffleDeck::with_last_drawn(1, Some(" /wp/ok.png ".to_string())).last_drawn(),
        Some("/wp/ok.png")
    );
}

#[test]
fn zero_seed_matches_fallback_and_max_seed_and_lifecycle_boundaries() {
    let pool = mk_keys(5);
    // Seed 0 maps to `FALLBACK_SEED` (0x9e37_79b9_7f4a_7c15) identically in stateful & stateless APIs.
    const FALLBACK: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut d_zero = ShuffleDeck::new(0);
    let mut d_fb = ShuffleDeck::new(FALLBACK);
    for _ in 0..10 {
        assert_eq!(d_zero.sync_and_draw(&pool, None), d_fb.sync_and_draw(&pool, None));
    }
    assert_eq!(
        pick_next_anti_repeat(&pool, Some(&pool[0]), &[], 0),
        pick_next_anti_repeat(&pool, Some(&pool[0]), &[], FALLBACK)
    );

    // `u64::MAX` seed and `from_system_time()` / `Default` operate cleanly.
    let mut d_max = ShuffleDeck::new(u64::MAX);
    assert!(d_max.sync_and_draw(&pool, None).is_some());
    let mut d_default = ShuffleDeck::default();
    assert!(d_default.sync_and_draw(&pool, None).is_some());

    // `with_last_drawn` avoids the given key on the very first draw; blank strings are ignored.
    let blank_init = ShuffleDeck::with_last_drawn(9, Some(" \u{2003}\t ".to_string()));
    assert_eq!(blank_init.last_drawn(), None);
    let two = mk_keys(2);
    let mut seeded = ShuffleDeck::with_last_drawn(9, Some(two[0].clone()));
    assert_eq!(seeded.last_drawn(), Some(two[0].as_str()));
    assert_eq!(seeded.sync_and_draw(&two, None).as_deref(), Some(two[1].as_str()));

    // `reset_cycle` clears remaining count while preserving `last_drawn` anti-repeat guard.
    seeded.reset_cycle();
    assert_eq!(seeded.remaining_count(), 0);
    assert_eq!(seeded.last_drawn(), Some(two[1].as_str()));
    assert_eq!(seeded.sync_and_draw(&two, None).as_deref(), Some(two[0].as_str()));

    // Mid-cycle rollover when the sole remaining card equals caller's `avoid_immediate`.
    let mut edge = ShuffleDeck::new(3);
    let first = edge.sync_and_draw(&two, None).unwrap();
    let other = if first == two[0] { &two[1] } else { &two[0] };
    assert_eq!(edge.remaining_count(), 1);
    let next = edge.sync_and_draw(&two, Some(other)).unwrap();
    assert_eq!(next, first, "must refill instead of emitting blocked sole remaining key");
}

#[test]
fn draw_distinct_batch_and_stateless_picker_edges() {
    let pool = mk_keys(3);
    let mut deck = ShuffleDeck::new(77);
    assert!(deck.draw_distinct_batch(&pool, 0, None).is_empty());
    assert!(deck.draw_distinct_batch(&[], 4, None).is_empty());

    // 1-item pool with count > 1 emits repeated sole item.
    let solo = mk_keys(1);
    assert_eq!(deck.draw_distinct_batch(&solo, 3, None), vec![solo[0].clone(); 3]);

    // `avoid_first` is honored on element 0 when pool has >= 2 items.
    let batch = deck.draw_distinct_batch(&pool, 3, Some(&pool[0]));
    assert_eq!(batch.len(), 3);
    assert_ne!(batch[0], pool[0]);
    assert_eq!(batch.iter().collect::<HashSet<_>>().len(), 3);

    // Unknown/stale history entries must not shrink the anti-repeat window.
    let stale_history = vec![
        "/wp/removed-1.png".to_string(),
        "/wp/removed-2.png".to_string(),
        pool[0].clone(),
        pool[1].clone(),
    ];
    let picked = pick_next_anti_repeat(&pool, Some(&pool[1]), &stale_history, 123);
    assert_eq!(picked.as_deref(), Some(pool[2].as_str()));

    // Whitespace-only `current` is ignored; unknown `current` is ignored.
    assert!(pick_next_anti_repeat(&pool, Some("\u{00A0}\t"), &[], 123).is_some());
    assert!(pick_next_anti_repeat(&pool, Some("/wp/unknown.png"), &[], 123).is_some());

    // Both `dedup_candidates` and `pick_next_anti_repeat` trim keys consistently, so padded
    // candidates match `current` and never repeat immediately when another candidate exists.
    let padded_pool = vec![" /wp/a.png ".to_string(), "/wp/b.png".to_string()];
    assert_eq!(
        super::deck::dedup_candidates(&[" /wp/a.png ".to_string(), "/wp/a.png".to_string()]),
        vec!["/wp/a.png".to_string()]
    );
    for seed in 1..64_u64 {
        assert_eq!(
            pick_next_anti_repeat(&padded_pool, Some(" /wp/a.png "), &[], seed).as_deref(),
            Some("/wp/b.png"),
            "seed={seed} must avoid trimmed current key"
        );
    }
}

#[test]
fn multi_output_helpers_edge_cases_and_mode_mapping() {
    let img = mk_item(0, WallpaperKind::Image);
    let vid = mk_item(1, WallpaperKind::Video);
    let scene = mk_item(2, WallpaperKind::Scene);
    let web = mk_item(3, WallpaperKind::Web);
    assert_eq!(selection_entry_for_item(&img).mode, "preview");
    assert_eq!(selection_entry_for_item(&vid).mode, "live");
    assert_eq!(selection_entry_for_item(&scene).mode, "live");
    assert_eq!(selection_entry_for_item(&web).mode, "live");
    assert_eq!(
        selection_entry_for_item(&vid).fallback,
        vid.effective_preview_image()
            .map(|p| p.to_string_lossy().into_owned())
    );

    // Syncing ignores whitespace-only pinned paths, empty outputs, and unknown connectors.
    let mut state = WallpaperStateFile::default();
    state.set_output_wallpaper(
        "DP-1",
        Some(WallpaperSelectionEntry {
            path: " \u{3000}\t ".into(),
            mode: "preview".into(),
            fallback: None,
        }),
    );
    assert_eq!(sync_active_wallpaper_to_all_outputs(&mut state, &[]), 0);
    assert_eq!(
        sync_active_wallpaper_to_all_outputs(&mut state, &["DP-1".into(), "UNKNOWN-9".into()]),
        0
    );

    // Duplicate/blank canonical keys and blank outputs are filtered safely.
    let mut blank_item = mk_item(9, WallpaperKind::Image);
    blank_item.canonical_key = "\u{2003}\t".into();
    let outputs = vec!["\u{00A0}".into(), "DP-1".into(), "DP-1".into()];
    assert!(assign_distinct_shuffle_per_output(&mut state, &outputs, &[blank_item.clone()], 1).is_empty());
    assert!(assign_distinct_shuffle_per_output(&mut state, &[" \n".into()], std::slice::from_ref(&img), 1).is_empty());

    // Duplicate items preserve the first-seen entry's metadata (mode/fallback).
    let mut dup_vid = vid.clone();
    dup_vid.canonical_key = img.canonical_key.clone();
    state.set_output_fit_mode("DP-1", Some(WallpaperFitMode::Cover));
    let assigned = assign_distinct_shuffle_per_output(
        &mut state,
        &["DP-1".into()],
        &[img.clone(), dup_vid, blank_item],
        42,
    );
    assert_eq!(assigned.len(), 1);
    assert_eq!(assigned[0].1, img.canonical_key);
    assert_eq!(
        state.output_override("DP-1").and_then(|o| o.selection.as_ref()).map(|s| s.mode.as_str()),
        Some("preview")
    );
    assert_eq!(
        state.output_override("DP-1").and_then(|o| o.parsed_fit_mode()),
        Some(WallpaperFitMode::Cover)
    );
}

#[test]
fn assign_distinct_shuffle_per_output_matches_padded_canonical_keys() {
    let mut padded_a = mk_item(10, WallpaperKind::Image);
    padded_a.canonical_key = "  /wp/padded-a.png \u{3000}".into();
    let mut padded_b = mk_item(11, WallpaperKind::Video);
    padded_b.canonical_key = "\t/wp/padded-b.mp4 ".into();
    let mut dup_a = mk_item(12, WallpaperKind::Video);
    dup_a.canonical_key = "/wp/padded-a.png".into();

    let mut state = WallpaperStateFile::default();
    let outputs = vec!["DP-1".to_string(), "HDMI-A-1".to_string()];
    let assigned = assign_distinct_shuffle_per_output(&mut state, &outputs, &[padded_a, padded_b, dup_a], 99);
    assert_eq!(assigned.len(), 2, "trimmed keys must match deck output");
    let picked: HashSet<&str> = assigned.iter().map(|(_, k)| k.as_str()).collect();
    assert_eq!(picked, HashSet::from(["/wp/padded-a.png", "/wp/padded-b.mp4"]));
    for (out, key) in &assigned {
        let sel = state.output_override(out).and_then(|o| o.selection.as_ref()).expect("selection");
        assert_eq!(sel.path.trim(), key.as_str());
    }
    let a_out = assigned.iter().find(|(_, k)| k == "/wp/padded-a.png").map(|(o, _)| o.as_str()).expect("padded-a");
    assert_eq!(state.output_override(a_out).and_then(|o| o.selection.as_ref()).map(|s| s.mode.as_str()), Some("preview"));
}
